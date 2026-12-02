//! Window controls for the schedule service used by the SDK composition.
use hoh_kernel::{Cfg, Context, Inject, NoConfig, Plugin, Service};
use hoh_protocol::{Empty, IdParams, ScheduleUpdateParams};
use hoh_schedule::{
    RemoteScheduleDeliveryHistoryRequest, Schedule, ScheduleEditRequest, ScheduleId,
    SchedulePatch, ScheduleRunRequest,
};
use hoh_sdk_jsonrpc_server::HohRpcMethods;

#[derive(Inject)]
pub struct Deps {
    methods: Service<HohRpcMethods>,
    schedule: Service<Schedule>,
}

pub struct ScheduleRpc;

impl Plugin for ScheduleRpc {
    const NAME: &'static str = "hoh:schedule-rpc";
    type Config = NoConfig;
    type Deps = Deps;

    async fn apply(ctx: Context, deps: Deps, _: Cfg<NoConfig>) -> Result<(), hoh_kernel::Error> {
        let service = deps.schedule.clone();
        deps.methods.register(&ctx, "hoh/schedule/list", move |params| {
            let service = service.clone();
            async move {
                let _: Empty = serde_json::from_value(params)?;
                let result = service.list(Default::default()).await?;
                Ok(serde_json::to_value(result)?)
            }
        })?;

        let service = deps.schedule.clone();
        deps.methods.register(&ctx, "hoh/schedule/update", move |params| {
            let service = service.clone();
            async move {
                let request: ScheduleUpdateParams = serde_json::from_value(params)?;
                let Some(enabled) = request.patch.enabled else {
                    return Err("Schedule controls currently support enable and pause only.".into());
                };
                let result = service.remote_edit(ScheduleEditRequest::Update {
                    id: ScheduleId::from(request.id),
                    patch: SchedulePatch { active: Some(enabled), ..Default::default() },
                    expected_updated_at: None,
                }).await?;
                Ok(serde_json::to_value(result)?)
            }
        })?;

        let service = deps.schedule.clone();
        deps.methods.register(&ctx, "hoh/schedule/delete", move |params| {
            let service = service.clone();
            async move {
                let request: IdParams = serde_json::from_value(params)?;
                let result = service.remote_edit(ScheduleEditRequest::Delete {
                    id: ScheduleId::from(request.id),
                    expected_updated_at: None,
                }).await?;
                Ok(serde_json::to_value(result)?)
            }
        })?;

        let service = deps.schedule.clone();
        deps.methods.register(&ctx, "hoh/schedule/run-now", move |params| {
            let service = service.clone();
            async move {
                let request: IdParams = serde_json::from_value(params)?;
                let result = service.run(ScheduleRunRequest { id: ScheduleId::from(request.id) }, None).await?;
                Ok(serde_json::to_value(result)?)
            }
        })?;

        let service = deps.schedule.clone();
        deps.methods.register(&ctx, "hoh/schedule/history", move |params| {
            let service = service.clone();
            async move {
                let request: IdParams = serde_json::from_value(params)?;
                let result = service.remote_history(RemoteScheduleDeliveryHistoryRequest {
                    id: ScheduleId::from(request.id), limit: 50.0, before: None,
                }).await?;
                Ok(serde_json::to_value(result)?)
            }
        })?;

        Ok(())
    }
}
