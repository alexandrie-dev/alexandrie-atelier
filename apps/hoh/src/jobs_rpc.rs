//! Window controls for the optional background-jobs service.
use hoh_jobs::{JobId, Jobs, KillOutcome};
use hoh_kernel::{Cfg, Context, Inject, NoConfig, Plugin, Service};
use hoh_protocol::{JobKillParams, JobOutputParams};
use hoh_session::SessionId;
use hoh_sdk_jsonrpc_server::HohRpcMethods;

#[derive(Inject)]
pub struct Deps {
    methods: Service<HohRpcMethods>,
    jobs: Service<Jobs>,
}

pub struct JobsRpc;

impl Plugin for JobsRpc {
    const NAME: &'static str = "hoh:jobs-rpc";
    type Config = NoConfig;
    type Deps = Deps;

    async fn apply(ctx: Context, deps: Deps, _: Cfg<NoConfig>) -> Result<(), hoh_kernel::Error> {
        let jobs = deps.jobs.clone();
        deps.methods.register(&ctx, "hoh/jobs/output", move |params| {
            let jobs = jobs.clone();
            async move {
                let request: JobOutputParams = serde_json::from_value(params)?;
                let caller = SessionId::from(request.session_id);
                let result = jobs.read_at(&JobId::from(request.id), request.from, Some(&caller))?;
                Ok(serde_json::to_value(result)?)
            }
        })?;

        let jobs = deps.jobs.clone();
        deps.methods.register(&ctx, "hoh/jobs/kill", move |params| {
            let jobs = jobs.clone();
            async move {
                let request: JobKillParams = serde_json::from_value(params)?;
                let caller = SessionId::from(request.session_id);
                let outcome = jobs.kill(
                    &JobId::from(request.id),
                    Some(&caller),
                    Some("Stopped from Atelier"),
                )?;
                Ok(serde_json::json!({"outcome": match outcome {
                    KillOutcome::Requested => "requested",
                    KillOutcome::AlreadyFinished => "already-finished",
                }}))
            }
        })?;

        Ok(())
    }
}
