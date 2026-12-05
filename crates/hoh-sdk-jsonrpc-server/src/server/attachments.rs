use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use hoh_attachment::{Attachments, EncodedFileAttachment, FileAttachmentRef};
use hoh_error::BoxError;
use hoh_kernel::Context;
use hoh_protocol::{
    CHAT_FILE_CHUNK_BYTES, MAX_CHAT_FILE_BYTES, SdkEncodedFileBlock, SessionAttachmentReadParams,
    SessionAttachmentReadResult,
};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncSeekExt};

use crate::error::{error, type_error};

const MAX_TURN_FILE_BYTES: u64 = 80 * 1024 * 1024;

pub(super) async fn admit(
    ctx: &Context,
    block: Value,
    total_bytes: &mut u64,
) -> Result<Value, BoxError> {
    let SdkEncodedFileBlock {
        data,
        name,
        display,
        ..
    } = serde_json::from_value(block)?;
    let len = data.len() as u64;
    let padding = u64::from(data.ends_with('=')) + u64::from(data.ends_with("=="));
    let bytes = (len / 4 * 3).saturating_sub(padding);
    if len % 4 != 0 || bytes == 0 || bytes > MAX_CHAT_FILE_BYTES {
        return Err(type_error(
            "A file attachment must contain 1 byte to 50 MiB of Base64-encoded data.",
        ));
    }
    *total_bytes += bytes;
    if *total_bytes > MAX_TURN_FILE_BYTES {
        return Err(type_error(
            "File attachments can total up to 80 MiB per message.",
        ));
    }
    let store = ctx
        .get::<Attachments>()
        .ok_or_else(|| error("The engine has no attachment store."))?;
    let attachment = store
        .admit_encoded_file(&EncodedFileAttachment {
            name: Some(name),
            data,
        })
        .await?;
    let mut block = json!({"type": "file", "attachment": attachment});
    if let Some(display) = display {
        block["display"] = serde_json::to_value(display)?;
    }
    Ok(block)
}

/// Read bounded frames from the immutable, content-addressed file store.
pub(super) async fn read(
    ctx: &Context,
    params: SessionAttachmentReadParams,
) -> Result<Value, BoxError> {
    let reference = FileAttachmentRef {
        attachment_id: params.attachment.attachment_id.into(),
        name: params.attachment.name,
        bytes: params.attachment.bytes,
    };
    if params.offset >= reference.bytes || reference.bytes > MAX_CHAT_FILE_BYTES {
        return Err(type_error("Invalid chat attachment range."));
    }
    let store = ctx
        .get::<Attachments>()
        .ok_or_else(|| error("The engine has no attachment store."))?;
    let path = store
        .file_host_path(&reference)?
        .ok_or_else(|| error("The file attachment is unavailable."))?;
    let mut file = tokio::fs::File::open(path)
        .await
        .map_err(|_| error("The file attachment is unavailable."))?;
    let metadata = file.metadata().await?;
    if !metadata.is_file() || metadata.len() != reference.bytes {
        return Err(error("The file attachment has changed on disk."));
    }
    file.seek(std::io::SeekFrom::Start(params.offset)).await?;
    let mut bytes = vec![0; (reference.bytes - params.offset).min(CHAT_FILE_CHUNK_BYTES) as usize];
    file.read_exact(&mut bytes).await?;
    Ok(serde_json::to_value(SessionAttachmentReadResult {
        data: STANDARD.encode(bytes),
    })?)
}
