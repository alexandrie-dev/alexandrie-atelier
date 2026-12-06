//! Save selected attachments while their SDK question is still open.
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, Mutex},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use hoh_attachment::{
    Attachments, EncodedFileAttachment, ImageMediaType, SaveFileAttachment, SaveImageAttachment,
};
use hoh_error::BoxError;
use hoh_kernel::Context;
use hoh_protocol::{
    MAX_CHAT_FILE_BYTES, SdkQuestionAttachmentUpload, SdkUserQuestionAnswer,
    SdkUserQuestionRequest, SessionQuestionAttachmentsPrepareParams,
    SessionQuestionAttachmentsPrepareResult,
};
use hoh_timeout::AbortSignal;

const MAX_ATTACHMENTS: usize = 100;
const MAX_PREPARED_ANSWERS: usize = 32;
const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;
const MAX_BATCH_BYTES: u64 = 80 * 1024 * 1024;

#[derive(Clone, Default)]
pub(super) struct AttachmentQuestions {
    pending: Arc<Mutex<HashMap<String, Arc<AttachmentQuestion>>>>,
}

struct AttachmentQuestion {
    session_id: String,
    question_ids: HashSet<String>,
    signal: AbortSignal,
    prepared: Mutex<Prepared>,
}

#[derive(Default)]
pub(super) struct Prepared {
    by_receipt: HashMap<String, BTreeMap<String, String>>,
}

pub(super) struct OpenAttachments {
    active: AttachmentQuestions,
    request_id: String,
}

impl OpenAttachments {
    pub(super) fn take(self) -> Option<Prepared> {
        self.active.take(&self.request_id)
    }
}

impl Drop for OpenAttachments {
    fn drop(&mut self) {
        drop(self.active.take(&self.request_id));
    }
}

fn closed() -> BoxError {
    "This question is no longer waiting for attachments.".into()
}

impl AttachmentQuestions {
    pub(super) fn open(
        &self,
        request: &SdkUserQuestionRequest,
        signal: AbortSignal,
    ) -> OpenAttachments {
        crate::lock(&self.pending).insert(
            request.request_id.clone(),
            Arc::new(AttachmentQuestion {
                session_id: request.session_id.clone(),
                question_ids: request
                    .questions
                    .iter()
                    .map(|question| question.id.clone())
                    .collect(),
                signal,
                prepared: Mutex::new(Prepared::default()),
            }),
        );
        OpenAttachments {
            active: self.clone(),
            request_id: request.request_id.clone(),
        }
    }

    fn take(&self, request_id: &str) -> Option<Prepared> {
        let pending = crate::lock(&self.pending).remove(request_id)?;
        Some(std::mem::take(&mut *crate::lock(&pending.prepared)))
    }

    pub(super) fn clear(&self) {
        crate::lock(&self.pending).clear();
    }

    pub(super) fn supported(&self, session_id: &str, request_id: &str) -> bool {
        crate::lock(&self.pending)
            .get(request_id)
            .is_some_and(|question| question.session_id == session_id && !question.signal.aborted())
    }

    pub(super) async fn prepare(
        &self,
        ctx: &Context,
        params: SessionQuestionAttachmentsPrepareParams,
    ) -> Result<SessionQuestionAttachmentsPrepareResult, BoxError> {
        let pending = crate::lock(&self.pending)
            .get(&params.request_id)
            .filter(|pending| pending.session_id == params.session_id && !pending.signal.aborted())
            .cloned()
            .ok_or_else(closed)?;
        let count = params
            .attachments_by_question_id
            .values()
            .map(Vec::len)
            .sum::<usize>();
        if count == 0
            || count > MAX_ATTACHMENTS
            || params
                .attachments_by_question_id
                .iter()
                .any(|(id, uploads)| !pending.question_ids.contains(id) || uploads.is_empty())
        {
            return Err(
                "The attachments must belong to questions in this request (up to 100 files)."
                    .into(),
            );
        }
        let store = ctx
            .get::<Attachments>()
            .ok_or("The engine has no attachment store.")?;
        let mut file_bytes = 0;
        let mut image_bytes = 0;
        let mut lines = BTreeMap::new();
        for (id, uploads) in params.attachments_by_question_id {
            let mut references = Vec::new();
            for upload in uploads {
                pending.signal.throw_if_aborted()?;
                let (kind, file) = match upload {
                    SdkQuestionAttachmentUpload::File(file) => {
                        check_size(&file.data, MAX_CHAT_FILE_BYTES, &mut file_bytes)?;
                        (
                            "file",
                            store
                                .admit_encoded_file(&EncodedFileAttachment {
                                    data: file.data,
                                    name: Some(file.name),
                                })
                                .await?,
                        )
                    }
                    SdkQuestionAttachmentUpload::Image(image) => {
                        check_size(&image.data, MAX_IMAGE_BYTES, &mut image_bytes)?;
                        let (media_type, extension) = match image.mime_type {
                            hoh_protocol::ImageMediaType::Png => (ImageMediaType::Png, "png"),
                            hoh_protocol::ImageMediaType::Jpeg => (ImageMediaType::Jpeg, "jpg"),
                            hoh_protocol::ImageMediaType::Webp => (ImageMediaType::Webp, "webp"),
                            hoh_protocol::ImageMediaType::Gif => (ImageMediaType::Gif, "gif"),
                        };
                        let input = SaveImageAttachment {
                            data: STANDARD.decode(image.data.as_bytes())?,
                            media_type,
                            name: image.name.or_else(|| Some(format!("image.{extension}"))),
                        };
                        store.validate_image_batch(std::slice::from_ref(&input))?;
                        store.validate_image(&input).await?;
                        (
                            "image",
                            store
                                .save_file(&SaveFileAttachment {
                                    data: input.data,
                                    name: input.name,
                                })
                                .await?,
                        )
                    }
                };
                let path = store
                    .file_host_path(&file)?
                    .ok_or("The attachment is unavailable to the executor.")?;
                references.push(format!(
                    "Attached {kind} {}: {}",
                    serde_json::to_string(&file.name)?,
                    serde_json::to_string(&path)?
                ));
            }
            lines.insert(id, references.join("\n"));
        }
        let active = crate::lock(&self.pending);
        if pending.signal.aborted()
            || !active
                .get(&params.request_id)
                .is_some_and(|entry| Arc::ptr_eq(entry, &pending))
        {
            return Err(closed());
        }
        let mut prepared = crate::lock(&pending.prepared);
        if let Some((receipt, _)) = prepared
            .by_receipt
            .iter()
            .find(|(_, previous)| **previous == lines)
        {
            return Ok(SessionQuestionAttachmentsPrepareResult {
                receipt: receipt.clone(),
            });
        }
        if prepared.by_receipt.len() >= MAX_PREPARED_ANSWERS {
            return Err("The question already has too many prepared attachment replies.".into());
        }
        let receipt = hoh_util_crypto::random_uuid().to_string();
        prepared.by_receipt.insert(receipt.clone(), lines);
        Ok(SessionQuestionAttachmentsPrepareResult { receipt })
    }
}

fn check_size(data: &str, limit: u64, total: &mut u64) -> Result<(), BoxError> {
    let encoded = data.len() as u64;
    let padding = u64::from(data.ends_with('=')) + u64::from(data.ends_with("=="));
    let bytes = (encoded / 4 * 3).saturating_sub(padding);
    if encoded % 4 != 0 || bytes == 0 || bytes > limit || *total + bytes > MAX_BATCH_BYTES {
        return Err("The question answer attachments exceed the upload limit.".into());
    }
    *total += bytes;
    Ok(())
}

pub(super) fn append_prepared_paths(
    answer: &mut SdkUserQuestionAnswer,
    prepared: Option<Prepared>,
) -> Result<(), BoxError> {
    let Some(receipt) = answer.attachment_receipt.take() else {
        return Ok(());
    };
    let Some(mut lines) = prepared.and_then(|mut prepared| prepared.by_receipt.remove(&receipt))
    else {
        return Err("These attachments were not prepared for this question.".into());
    };
    for item in &mut answer.answers {
        if let Some(paths) = lines.remove(&item.id) {
            item.custom = Some(match item.custom.take() {
                Some(text) if !text.is_empty() => format!("{text}\n\n{paths}"),
                _ => paths,
            });
        }
    }
    Ok(())
}
