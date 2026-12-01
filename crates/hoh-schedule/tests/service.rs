use hoh_agent::AgentRegistryPlugin;
use hoh_kernel::{Context, Kernel};
use hoh_schedule::*;
use hoh_session::{SessionHeader, SessionId, SessionPlugin};
use hoh_session_persistence::SessionPersistenceService;
use hoh_session_persistence_jsonl::JsonlSessionPersistencePlugin;
use hoh_session_projection::SessionProjectionRegistry;
use hoh_storage::StoragePlugin;
use hoh_storage_domain::StorageDomainPlugin;
use hoh_storage_json::StorageJsonPlugin;
use hoh_timeout::AbortController;
use hoh_workspace::WorkspaceRegistryPlugin;
use serde_json::json;
use tempfile::TempDir;

struct Harness {
    kernel: Kernel,
    ctx: Context,
    root: TempDir,
    _schedule: hoh_kernel::Fiber,
}

impl Harness {
    async fn new() -> Self {
        Self::open(TempDir::new().unwrap(), true).await
    }

    async fn restart(self) -> Self {
        let Self { kernel, root, .. } = self;
        kernel.shutdown().await;
        Self::open(root, false).await
    }

    async fn open(root: TempDir, seed_session: bool) -> Self {
        let kernel = Kernel::start();
        let ctx = kernel.root();
        ctx.plugin::<StoragePlugin>(json!({}))
            .unwrap()
            .settled()
            .await
            .unwrap();
        ctx.plugin::<StorageJsonPlugin>(
            json!({"root":root.path().join("storage").to_string_lossy()}),
        )
        .unwrap()
        .settled()
        .await
        .unwrap();
        ctx.plugin::<StorageDomainPlugin>(json!({"backend":"json"}))
            .unwrap()
            .settled()
            .await
            .unwrap();
        ctx.plugin::<SessionPlugin>(json!({}))
            .unwrap()
            .settled()
            .await
            .unwrap();
        ctx.plugin::<SessionProjectionRegistry>(json!({}))
            .unwrap()
            .settled()
            .await
            .unwrap();
        ctx.plugin::<AgentRegistryPlugin>(json!({}))
            .unwrap()
            .settled()
            .await
            .unwrap();
        ctx.plugin::<JsonlSessionPersistencePlugin>(
            json!({"root":root.path().join("sessions").to_string_lossy(),"compression":"none"}),
        )
        .unwrap()
        .settled()
        .await
        .unwrap();
        if seed_session {
            let persistence = ctx.get::<SessionPersistenceService>().unwrap();
            let header = SessionHeader::new(SessionId::from("session-existing"), 1);
            let handle = persistence.create(&header, None).await.unwrap();
            handle.flush(None).await.unwrap();
            handle.close().await.unwrap();
        }
        ctx.plugin::<WorkspaceRegistryPlugin>(json!({}))
            .unwrap()
            .settled()
            .await
            .unwrap();
        let schedule = ctx.plugin::<SchedulePlugin>(json!({})).unwrap();
        schedule.settled().await.unwrap();
        if schedule.state() != hoh_kernel::FiberState::Active {
            let snapshot = ctx.reflect().store().await;
            let info = snapshot
                .fibers
                .into_iter()
                .find(|fiber| fiber.uid == schedule.uid())
                .unwrap();
            panic!("schedule pending on {:?}", info.missing);
        }
        Self {
            kernel,
            ctx,
            root,
            _schedule: schedule,
        }
    }

    fn service(&self) -> hoh_kernel::Service<Schedule> {
        self.ctx.get::<Schedule>().unwrap()
    }
}

fn future_request(title: &str) -> ScheduleCreateRequest {
    ScheduleCreateRequest {
        title: title.into(),
        prompt: "future reminder".into(),
        timing: ScheduleTiming::At {
            at: AtInput::Instant("2099-01-01T00:00:00.000Z".into()),
        },
        target: Some(ScheduleTargetRequest::Session {
            session_id: SessionId::from("session-existing"),
        }),
    }
}

#[tokio::test]
async fn management_create_list_view_and_delete_are_durable_operations() {
    let harness = Harness::new().await;
    let service = harness.service();
    let created = service
        .remote_create(future_request(" Future "))
        .await
        .unwrap();
    assert_eq!(created.record.title(), "Future");
    assert_eq!(created.status, ScheduleStatus::Active);
    assert!(matches!(created.target, ScheduleTarget::Session { .. }));

    let listed = service.list(ScheduleListRequest::default()).await.unwrap();
    assert_eq!(listed.total, 1);
    assert_eq!(listed.items[0].record.id(), created.record.id());
    assert!(matches!(
        service
            .view(ScheduleViewRequest {
                id: created.record.id().clone()
            })
            .await
            .unwrap(),
        ScheduleViewResult::Entry(_)
    ));

    let deleted = service
        .remote_edit(ScheduleEditRequest::Delete {
            id: created.record.id().clone(),
            expected_updated_at: Some(created.updated_at.clone()),
        })
        .await
        .unwrap();
    assert!(matches!(
        deleted,
        ScheduleEditResult::Deleted { deleted: true, .. }
    ));
    assert_eq!(
        service
            .list(ScheduleListRequest::default())
            .await
            .unwrap()
            .total,
        0
    );
    harness.kernel.shutdown().await;
}

#[tokio::test]
async fn optimistic_edit_conflict_is_non_mutating() {
    let harness = Harness::new().await;
    let service = harness.service();
    let created = service
        .remote_create(future_request("Original"))
        .await
        .unwrap();
    let result = service
        .remote_edit(ScheduleEditRequest::Update {
            id: created.record.id().clone(),
            patch: SchedulePatch {
                title: Some("Changed".into()),
                ..SchedulePatch::default()
            },
            expected_updated_at: Some(Some("2000-01-01T00:00:00.000Z".into())),
        })
        .await
        .unwrap();
    assert!(matches!(result, ScheduleEditResult::Conflict(_)));
    let ScheduleViewResult::Entry(viewed) = service
        .view(ScheduleViewRequest {
            id: created.record.id().clone(),
        })
        .await
        .unwrap()
    else {
        panic!("task disappeared")
    };
    assert_eq!(viewed.record.title(), "Original");
    harness.kernel.shutdown().await;
}

#[tokio::test]
async fn deleted_task_rejects_stale_form_after_restart() {
    let harness = Harness::new().await;
    let service = harness.service();
    let created = service
        .remote_create(future_request("Review"))
        .await
        .unwrap();
    let id = created.record.id().clone();
    let delete = ScheduleEditRequest::Delete {
        id: id.clone(),
        expected_updated_at: Some(created.updated_at.clone()),
    };
    assert_eq!(
        service.remote_edit(delete.clone()).await.unwrap(),
        ScheduleEditResult::Deleted {
            id: id.clone(),
            deleted: true,
        }
    );
    drop(service);

    let harness = harness.restart().await;
    let service = harness.service();
    let replacement = service
        .remote_create(future_request("Review"))
        .await
        .unwrap();
    assert_ne!(replacement.record.id(), &id);
    let stale = service
        .remote_edit(ScheduleEditRequest::Update {
            id: id.clone(),
            patch: SchedulePatch {
                title: Some("Stale form".into()),
                ..SchedulePatch::default()
            },
            expected_updated_at: Some(created.updated_at),
        })
        .await
        .unwrap();
    let not_found = ScheduleNotFoundResult {
        id,
        code: ScheduleNotFoundCode::ScheduleNotFound,
    };
    assert_eq!(stale, ScheduleEditResult::NotFound(not_found.clone()));
    assert_eq!(
        service.remote_edit(delete).await.unwrap(),
        ScheduleEditResult::NotFound(not_found)
    );
    assert_eq!(service.catalog().await.unwrap(), vec![replacement]);
    harness.kernel.shutdown().await;
}

#[tokio::test]
async fn concurrent_forms_with_the_same_revision_commit_only_once() {
    let harness = Harness::new().await;
    let service = harness.service();
    let created = service
        .remote_create(future_request("Original"))
        .await
        .unwrap();
    let id = created.record.id().clone();
    let update = |title: &str| ScheduleEditRequest::Update {
        id: id.clone(),
        patch: SchedulePatch {
            title: Some(title.into()),
            ..SchedulePatch::default()
        },
        expected_updated_at: Some(created.updated_at.clone()),
    };
    let (first, second) = tokio::join!(
        service.remote_edit(update("First editor")),
        service.remote_edit(update("Second editor")),
    );
    let winner = match (first.unwrap(), second.unwrap()) {
        (ScheduleEditResult::Entry(entry), ScheduleEditResult::Conflict(conflict)) => {
            assert_eq!(entry.record.title(), "First editor");
            assert_eq!(conflict.id, id);
            entry
        }
        (ScheduleEditResult::Conflict(conflict), ScheduleEditResult::Entry(entry)) => {
            assert_eq!(entry.record.title(), "Second editor");
            assert_eq!(conflict.id, id);
            entry
        }
        results => panic!("expected one saved revision and one conflict, got {results:?}"),
    };
    assert!(winner.updated_at > created.updated_at);
    drop(service);

    let harness = harness.restart().await;
    assert_eq!(
        harness
            .service()
            .view(ScheduleViewRequest { id })
            .await
            .unwrap(),
        ScheduleViewResult::Entry(winner)
    );
    harness.kernel.shutdown().await;
}

#[tokio::test]
async fn equivalent_daily_time_edit_keeps_the_occurrence_and_target() {
    let harness = Harness::new().await;
    let service = harness.service();
    let utc_hour = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        / 3600
        % 24;
    let time_zone = if (6..=9).contains(&utc_hour) {
        "Etc/GMT+12"
    } else {
        "UTC"
    };
    let daily = |time: &str| ScheduleTiming::Daily {
        daily: DailyInput {
            time: time.into(),
            time_zone: time_zone.into(),
        },
    };
    let created = service
        .remote_create(ScheduleCreateRequest {
            timing: daily("09:00:00.1"),
            ..future_request("Daily review")
        })
        .await
        .unwrap();
    let id = created.record.id().clone();
    let ScheduleEditResult::Entry(updated) = service
        .remote_edit(ScheduleEditRequest::Update {
            id: id.clone(),
            patch: SchedulePatch {
                title: Some("Morning review".into()),
                prompt: Some("Review outstanding changes".into()),
                timing: Some(daily("09:00:00.100")),
                ..SchedulePatch::default()
            },
            expected_updated_at: Some(created.updated_at.clone()),
        })
        .await
        .unwrap()
    else {
        panic!("same-time edit did not save")
    };
    assert_eq!(updated.record.scheduled_at(), created.record.scheduled_at());
    assert_eq!(updated.target, created.target);
    assert_eq!(updated.record.title(), "Morning review");
    assert_eq!(updated.record.prompt(), "Review outstanding changes");
    assert_eq!(updated.status, ScheduleStatus::Active);
    drop(service);

    let harness = harness.restart().await;
    assert_eq!(
        harness
            .service()
            .view(ScheduleViewRequest { id })
            .await
            .unwrap(),
        ScheduleViewResult::Entry(updated)
    );
    harness.kernel.shutdown().await;
}

#[tokio::test]
async fn catalog_pages_follow_due_order_and_durable_pause_state() {
    let harness = Harness::new().await;
    let service = harness.service();
    let create = |title, instant: &str| {
        service.remote_create(ScheduleCreateRequest {
            timing: ScheduleTiming::At {
                at: AtInput::Instant(instant.into()),
            },
            ..future_request(title)
        })
    };
    let latest = create("Latest", "2099-01-03T00:00:00.000Z").await.unwrap();
    let earliest = create("Earliest", "2099-01-01T00:00:00.000Z")
        .await
        .unwrap();
    let middle = create("Middle", "2099-01-02T00:00:00.000Z").await.unwrap();
    let id = middle.record.id().clone();
    let toggle = |active, updated_at| ScheduleEditRequest::Update {
        id: id.clone(),
        patch: SchedulePatch {
            active: Some(active),
            ..SchedulePatch::default()
        },
        expected_updated_at: Some(updated_at),
    };
    let ScheduleEditResult::Entry(paused) = service
        .remote_edit(toggle(false, middle.updated_at))
        .await
        .unwrap()
    else {
        panic!("pause did not save")
    };
    assert_eq!(paused.status, ScheduleStatus::Paused);
    drop(service);

    let harness = harness.restart().await;
    let service = harness.service();
    for (offset, expected) in [
        (0, Some(earliest.clone())),
        (1, Some(latest.clone())),
        (2, None),
    ] {
        let page = service
            .list(ScheduleListRequest {
                limit: Some(1),
                offset: Some(offset),
                active: Some(true),
            })
            .await
            .unwrap();
        assert_eq!(page.total, 2);
        assert_eq!(page.shown, u64::from(expected.is_some()));
        assert_eq!(page.items, expected.into_iter().collect::<Vec<_>>());
    }
    let inactive = service
        .list(ScheduleListRequest {
            active: Some(false),
            ..ScheduleListRequest::default()
        })
        .await
        .unwrap();
    assert_eq!(inactive.items, vec![*paused.clone()]);
    assert_eq!(service.delete_inactive().await.unwrap().deleted, 0);

    let ScheduleEditResult::Entry(resumed) = service
        .remote_edit(toggle(true, paused.updated_at))
        .await
        .unwrap()
    else {
        panic!("resume did not save")
    };
    assert_eq!(resumed.status, ScheduleStatus::Active);
    assert_eq!(resumed.record.scheduled_at(), paused.record.scheduled_at());
    assert_eq!(
        service.catalog().await.unwrap(),
        vec![earliest, *resumed, latest]
    );
    harness.kernel.shutdown().await;
}

#[tokio::test]
async fn past_one_off_create_and_edit_leave_the_catalog_unchanged() {
    let harness = Harness::new().await;
    let service = harness.service();
    let created = service.remote_create(future_request("Keep")).await.unwrap();
    let timing = ScheduleTiming::At {
        at: AtInput::Instant("2000-01-01T00:00:00.000Z".into()),
    };
    let create_error = service
        .create(
            ScheduleCreateRequest {
                timing: timing.clone(),
                ..future_request("Invalid")
            },
            None,
            None,
        )
        .await
        .unwrap_err();
    let edit_error = service
        .edit(
            ScheduleEditRequest::Update {
                id: created.record.id().clone(),
                patch: SchedulePatch {
                    timing: Some(timing),
                    ..SchedulePatch::default()
                },
                expected_updated_at: Some(created.updated_at.clone()),
            },
            None,
            None,
        )
        .await
        .unwrap_err();
    for error in [create_error, edit_error] {
        assert_eq!(
            error.downcast_ref::<ScheduleInputError>().unwrap().code(),
            ScheduleInputErrorCode::NotFuture
        );
    }
    drop(service);

    let harness = harness.restart().await;
    assert_eq!(harness.service().catalog().await.unwrap(), vec![created]);
    harness.kernel.shutdown().await;
}

#[tokio::test]
async fn list_validates_page_bounds_before_reading() {
    let harness = Harness::new().await;
    let error = harness
        .service()
        .list(ScheduleListRequest {
            limit: Some(501),
            offset: None,
            active: None,
        })
        .await
        .unwrap_err();
    let error = error.downcast::<ScheduleInputError>().unwrap();
    assert_eq!(error.code(), ScheduleInputErrorCode::InvalidRule);
    assert_eq!(
        error.to_string(),
        "limit must be 1-500 and offset must be a non-negative integer."
    );
    harness.kernel.shutdown().await;
}

#[tokio::test]
async fn implicit_new_session_target_requires_a_session_creation_provider() {
    let harness = Harness::new().await;
    let mut request = future_request("Needs provider");
    request.target = None;
    let error = harness.service().remote_create(request).await.unwrap_err();
    let error = error.downcast::<hoh_error::HarnessError>().unwrap();
    assert_eq!(error.name(), "RemoteError");
    assert_eq!(error.code(), "schedule/input-invalid");
    assert_eq!(
        error.message(),
        "This Host cannot create Sessions; choose an existing Session target."
    );
    assert_eq!(
        error.detail::<serde_json::Value>(),
        Some(&json!({"code":"invalid_rule"}))
    );
    assert_eq!(
        harness
            .service()
            .list(ScheduleListRequest::default())
            .await
            .unwrap()
            .total,
        0
    );
    harness.kernel.shutdown().await;
}

#[tokio::test]
async fn an_aborted_create_keeps_the_abort_reason_and_does_not_write() {
    let harness = Harness::new().await;
    let controller = AbortController::new();
    controller.abort();
    let expected = controller.signal().reason().unwrap();
    let error = harness
        .service()
        .create(future_request("Cancelled"), None, Some(controller.signal()))
        .await
        .unwrap_err();
    assert!(hoh_timeout::is_abort_error(error.as_ref()));
    assert!(expected.ptr_eq(hoh_error::SharedError::of(error.as_ref()).unwrap()));
    assert_eq!(
        harness
            .service()
            .list(ScheduleListRequest::default())
            .await
            .unwrap()
            .total,
        0
    );
    harness.kernel.shutdown().await;
}

#[tokio::test]
async fn plugin_teardown_closes_the_service_before_future_mutations() {
    let harness = Harness::new().await;
    let service = harness.service();
    harness._schedule.dispose().await;
    assert_eq!(
        service
            .remote_create(future_request("Too late"))
            .await
            .unwrap_err()
            .to_string(),
        "Schedule service is stopping"
    );
    harness.kernel.shutdown().await;
}

#[tokio::test]
async fn weekly_rule_equivalence_preserves_a_paused_occurrence_across_reopen() {
    let harness = Harness::new().await;
    let service = harness.service();
    let hour = (std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        / 3600
        + 12)
        % 24;
    let time = format!("{hour:02}:00:00");
    let weekly = |weekdays, suffix| ScheduleTiming::Weekly {
        weekly: WeeklyInput {
            time: format!("{time}{suffix}"),
            time_zone: "UTC".into(),
            weekdays,
        },
    };
    let original = service
        .remote_create(ScheduleCreateRequest {
            timing: weekly(vec![3, 1], ".1"),
            ..future_request("Weekly review")
        })
        .await
        .unwrap();
    let sibling = service
        .remote_create(future_request("Independent"))
        .await
        .unwrap();
    let id = original.record.id().clone();
    let edit = |timing, active, expected_updated_at| ScheduleEditRequest::Update {
        id: id.clone(),
        patch: SchedulePatch {
            timing: Some(timing),
            active,
            ..SchedulePatch::default()
        },
        expected_updated_at: Some(expected_updated_at),
    };
    let ScheduleEditResult::Entry(paused) = service
        .remote_edit(edit(
            weekly(vec![1, 3], ".100"),
            Some(false),
            original.updated_at,
        ))
        .await
        .unwrap()
    else {
        panic!("equivalent weekly edit was refused")
    };
    assert_eq!(paused.record.scheduled_at(), original.record.scheduled_at());
    assert_eq!(paused.target, original.target);
    assert_eq!(paused.status, ScheduleStatus::Paused);
    drop(service);

    let harness = harness.restart().await;
    let service = harness.service();
    assert_eq!(
        service
            .view(ScheduleViewRequest { id: id.clone() })
            .await
            .unwrap(),
        ScheduleViewResult::Entry(paused.clone())
    );
    let ScheduleEditResult::Entry(rescheduled) = service
        .remote_edit(edit(
            weekly(vec![2, 4], ".100"),
            Some(true),
            paused.updated_at,
        ))
        .await
        .unwrap()
    else {
        panic!("different weekly edit was refused")
    };
    assert_ne!(
        rescheduled.record.scheduled_at(),
        original.record.scheduled_at()
    );
    assert_eq!(rescheduled.record.id(), &id);
    assert_eq!(rescheduled.target, original.target);
    assert_eq!(rescheduled.status, ScheduleStatus::Active);
    assert_eq!(
        service
            .view(ScheduleViewRequest {
                id: sibling.record.id().clone()
            })
            .await
            .unwrap(),
        ScheduleViewResult::Entry(Box::new(sibling))
    );
    harness.kernel.shutdown().await;
}

#[tokio::test]
async fn stale_schedule_edit_cannot_revert_a_new_due_order_after_reopen() {
    let harness = Harness::new().await;
    let service = harness.service();
    let first = service
        .remote_create(future_request("Initially first"))
        .await
        .unwrap();
    let second = service
        .remote_create(ScheduleCreateRequest {
            timing: ScheduleTiming::At {
                at: AtInput::Instant("2099-01-02T00:00:00.000Z".into()),
            },
            ..future_request("Independent second")
        })
        .await
        .unwrap();
    let id = first.record.id().clone();
    let stale_revision = first.updated_at.clone();
    let ScheduleEditResult::Entry(moved) = service
        .remote_edit(ScheduleEditRequest::Update {
            id: id.clone(),
            patch: SchedulePatch {
                timing: Some(ScheduleTiming::At {
                    at: AtInput::Instant("2099-01-03T00:00:00.000Z".into()),
                }),
                ..SchedulePatch::default()
            },
            expected_updated_at: Some(stale_revision.clone()),
        })
        .await
        .unwrap()
    else {
        panic!("rescheduling failed")
    };
    assert_ne!(moved.updated_at, stale_revision);
    assert_eq!(moved.target, first.target);
    drop(service);

    let harness = harness.restart().await;
    let service = harness.service();
    let prior = service.catalog().await.unwrap();
    assert_eq!(prior, vec![second, *moved.clone()]);
    let stale = service
        .remote_edit(ScheduleEditRequest::Update {
            id,
            patch: SchedulePatch {
                timing: Some(ScheduleTiming::At {
                    at: AtInput::Instant(first.record.scheduled_at().into()),
                }),
                ..SchedulePatch::default()
            },
            expected_updated_at: Some(stale_revision),
        })
        .await
        .unwrap();
    assert!(matches!(stale, ScheduleEditResult::Conflict(_)));
    assert_eq!(service.catalog().await.unwrap(), prior);
    harness.kernel.shutdown().await;
}
