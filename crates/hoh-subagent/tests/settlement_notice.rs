//! `waitForTreeWork` joins each child's result promise, which settles only after the parent notice
//! (`manager.ts` settlement observer); the external-run notice reads «Background subagent … finished». The Rust join must not return while the notice is pending.

use futures_util::future::BoxFuture;
use hoh_agent_loop_testkit::{
    AgentLoopTestDependenciesOptions, mount_agent_loop_test_dependencies,
    mount_agent_loop_test_harness,
};
use hoh_error::BoxError;
use hoh_kernel::Kernel;
use hoh_llm::ContentBlock;
use hoh_session::SessionId;
use hoh_subagent::{
    ResolvedSubagentStartRequest, SubagentActivationSpec, SubagentCapabilities,
    SubagentDeliveryTarget, SubagentPlugin, SubagentProvider, SubagentResult, SubagentRun,
    SubagentStartRequest, Subagents,
};
use hoh_timeout::AbortController;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;

/// A child whose teardown (`dispose`) stays pending until the test opens the gate.
struct SlowTeardownRun {
    id: SessionId,
    gate: Arc<Notify>,
    open: Arc<std::sync::atomic::AtomicBool>,
}

impl SubagentRun for SlowTeardownRun {
    fn id(&self) -> &SessionId {
        &self.id
    }
    fn result(&self) -> BoxFuture<'static, Result<SubagentResult, BoxError>> {
        Box::pin(async {
            Ok(SubagentResult::completed(vec![ContentBlock::text(
                "closing words",
            )]))
        })
    }
    fn dispose(&self) -> BoxFuture<'static, Result<(), BoxError>> {
        let gate = self.gate.clone();
        let open = self.open.clone();
        Box::pin(async move {
            loop {
                let notified = gate.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if open.load(std::sync::atomic::Ordering::SeqCst) {
                    return Ok(());
                }
                notified.await;
            }
        })
    }
}

struct Provider {
    name: &'static str,
    child: &'static str,
    gate: Arc<Notify>,
    open: Arc<std::sync::atomic::AtomicBool>,
}

impl SubagentProvider for Provider {
    fn name(&self) -> &str {
        self.name
    }
    fn capabilities(&self) -> SubagentCapabilities {
        SubagentCapabilities::default()
    }
    fn inherits_parent_context(&self) -> bool {
        false
    }
    fn supports_start(&self) -> bool {
        true
    }
    fn start(
        &self,
        _request: ResolvedSubagentStartRequest,
    ) -> Option<BoxFuture<'static, Result<Arc<dyn SubagentRun>, BoxError>>> {
        let run: Arc<dyn SubagentRun> = Arc::new(SlowTeardownRun {
            id: SessionId::from(self.child),
            gate: self.gate.clone(),
            open: self.open.clone(),
        });
        Some(Box::pin(async move { Ok(run) }))
    }
}

fn notice_count(parent: &Arc<dyn hoh_agent::Agent>) -> usize {
    parent
        .session()
        .snapshot_events(None, None)
        .iter()
        .filter(|event| event.data().to_string().contains("Background subagent"))
        .count()
}

#[tokio::test]
async fn wait_for_tree_work_returns_only_after_the_parent_received_the_notice() {
    let kernel = Kernel::start();
    let ctx = kernel.root();
    mount_agent_loop_test_dependencies(
        &ctx,
        AgentLoopTestDependenciesOptions {
            working_directory: true,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let harness = mount_agent_loop_test_harness(&ctx).await.unwrap();
    ctx.plugin::<SubagentPlugin>(json!({}))
        .unwrap()
        .settled()
        .await
        .unwrap();
    let subagents = ctx.get::<Subagents>().unwrap();
    let gate = Arc::new(Notify::new());
    let open = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let _registration = subagents
        .register_provider(Arc::new(Provider {
            name: "slow",
            child: "slow-child",
            gate: gate.clone(),
            open: open.clone(),
        }))
        .unwrap();
    let parent = harness.create(SessionId::from("parent")).await.unwrap();
    let activation = subagents
        .start_activation(SubagentActivationSpec {
            provider: "slow".into(),
            label: "task".into(),
            name: None,
            child_id: None,
            delivery: SubagentDeliveryTarget::Parent,
            request: SubagentStartRequest {
                cwd: None,
                agent_preset: None,
                label: None,
                prompt: vec![ContentBlock::text("work")],
                parent: parent.clone(),
                signal: AbortController::new().signal(),
                agent_options: None,
                output_schema: None,
                max_depth: None,
            },
        })
        .await
        .unwrap();
    assert_eq!(notice_count(&parent), 0);
    let first_waiter = subagents.wait_for_tree_work(&parent);
    let second_waiter = subagents.wait_for_tree_work(&parent);
    tokio::pin!(first_waiter, second_waiter);
    assert!(futures_util::poll!(&mut first_waiter).is_pending());
    assert!(futures_util::poll!(&mut second_waiter).is_pending());
    assert_eq!(notice_count(&parent), 0);

    open.store(true, std::sync::atomic::Ordering::SeqCst);
    gate.notify_waiters();
    let joined = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(&mut first_waiter, &mut second_waiter)
    })
    .await
    .expect("wait_for_tree_work never returned");
    assert!(joined.0.unwrap());
    assert!(joined.1.unwrap());
    assert_eq!(
        notice_count(&parent),
        1,
        "both joins must return only after the parent received its one notice"
    );
    assert!(!subagents.wait_for_tree_work(&parent).await.unwrap());
    drop(activation);
    kernel.shutdown().await;
}

// T3 orchestration-v2/DelegatedCompletionDelivery.test.ts isolates completion
// delivery by parent and settles each task only once. Atelier uses session notices.
#[tokio::test]
async fn t3_concurrent_child_settlements_reach_only_their_own_parent_once() {
    let kernel = Kernel::start();
    let ctx = kernel.root();
    mount_agent_loop_test_dependencies(
        &ctx,
        AgentLoopTestDependenciesOptions {
            working_directory: true,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let harness = mount_agent_loop_test_harness(&ctx).await.unwrap();
    ctx.plugin::<SubagentPlugin>(json!({}))
        .unwrap()
        .settled()
        .await
        .unwrap();
    let subagents = ctx.get::<Subagents>().unwrap();
    let first_gate = Arc::new(Notify::new());
    let first_open = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let second_gate = Arc::new(Notify::new());
    let second_open = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let _first_registration = subagents
        .register_provider(Arc::new(Provider {
            name: "first",
            child: "first-child",
            gate: first_gate.clone(),
            open: first_open.clone(),
        }))
        .unwrap();
    let _second_registration = subagents
        .register_provider(Arc::new(Provider {
            name: "second",
            child: "second-child",
            gate: second_gate.clone(),
            open: second_open.clone(),
        }))
        .unwrap();
    let first_parent = harness
        .create(SessionId::from("first-parent"))
        .await
        .unwrap();
    let second_parent = harness
        .create(SessionId::from("second-parent"))
        .await
        .unwrap();
    let spec = |provider: &str, parent: Arc<dyn hoh_agent::Agent>| SubagentActivationSpec {
        provider: provider.into(),
        label: "task".into(),
        name: None,
        child_id: None,
        delivery: SubagentDeliveryTarget::Parent,
        request: SubagentStartRequest {
            cwd: None,
            agent_preset: None,
            label: None,
            prompt: vec![ContentBlock::text("work")],
            parent,
            signal: AbortController::new().signal(),
            agent_options: None,
            output_schema: None,
            max_depth: None,
        },
    };
    let _first = subagents
        .start_activation(spec("first", first_parent.clone()))
        .await
        .unwrap();
    let _second = subagents
        .start_activation(spec("second", second_parent.clone()))
        .await
        .unwrap();
    assert_eq!(notice_count(&first_parent), 0);
    assert_eq!(notice_count(&second_parent), 0);
    first_open.store(true, std::sync::atomic::Ordering::SeqCst);
    first_gate.notify_waiters();
    assert!(
        tokio::time::timeout(
            Duration::from_secs(10),
            subagents.wait_for_tree_work(&first_parent)
        )
        .await
        .unwrap()
        .unwrap()
    );
    assert_eq!(notice_count(&first_parent), 1);
    assert_eq!(notice_count(&second_parent), 0);
    second_open.store(true, std::sync::atomic::Ordering::SeqCst);
    second_gate.notify_waiters();
    assert!(
        tokio::time::timeout(
            Duration::from_secs(10),
            subagents.wait_for_tree_work(&second_parent)
        )
        .await
        .unwrap()
        .unwrap()
    );
    assert_eq!(notice_count(&first_parent), 1);
    assert_eq!(notice_count(&second_parent), 1);
    kernel.shutdown().await;
}

// T3 delegated completion delivery distinguishes direct result handling from a
// parent wake. Atelier exposes that choice as Caller versus Parent delivery.
#[tokio::test]
async fn t3_delivery_target_returns_the_child_result_without_duplicate_parent_notices() {
    for (delivery, notices) in [
        (SubagentDeliveryTarget::Caller, 0),
        (SubagentDeliveryTarget::Parent, 1),
    ] {
        let kernel = Kernel::start();
        let ctx = kernel.root();
        mount_agent_loop_test_dependencies(
            &ctx,
            AgentLoopTestDependenciesOptions {
                working_directory: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let harness = mount_agent_loop_test_harness(&ctx).await.unwrap();
        ctx.plugin::<SubagentPlugin>(json!({}))
            .unwrap()
            .settled()
            .await
            .unwrap();
        let subagents = ctx.get::<Subagents>().unwrap();
        let _registration = subagents
            .register_provider(Arc::new(Provider {
                name: "slow",
                child: "slow-child",
                gate: Arc::new(Notify::new()),
                open: Arc::new(std::sync::atomic::AtomicBool::new(true)),
            }))
            .unwrap();
        let parent = harness.create(SessionId::from("parent")).await.unwrap();
        let activation = subagents
            .start_activation(SubagentActivationSpec {
                provider: "slow".into(),
                label: "task".into(),
                name: None,
                child_id: None,
                delivery,
                request: SubagentStartRequest {
                    cwd: None,
                    agent_preset: None,
                    label: None,
                    prompt: vec![ContentBlock::text("work")],
                    parent: parent.clone(),
                    signal: AbortController::new().signal(),
                    agent_options: None,
                    output_schema: None,
                    max_depth: None,
                },
            })
            .await
            .unwrap();
        let result = tokio::time::timeout(Duration::from_secs(10), activation.result)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(result.output, vec![ContentBlock::text("closing words")]);
        assert_eq!(notice_count(&parent), notices);
        kernel.shutdown().await;
    }
}
