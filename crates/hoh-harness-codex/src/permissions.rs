//! Translate Atelier's presets to the permission settings accepted by the Codex app-server.

use hoh_external_harness::{AccessMode, HarnessFailure, code};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Clone, Debug)]
pub(crate) struct ModeSettings {
    pub access: AccessMode,
    pub approval_policy: Value,
    pub reviewer: &'static str,
    pub sandbox: &'static str,
    pub sandbox_policy: Value,
}

pub(crate) fn mode_settings(access: AccessMode) -> ModeSettings {
    match access {
        AccessMode::Confirm => ModeSettings {
            access,
            approval_policy: json!("untrusted"),
            reviewer: "user",
            sandbox: "workspace-write",
            sandbox_policy: json!({"type":"workspaceWrite"}),
        },
        AccessMode::AutoAcceptEdits | AccessMode::AcceptEdits => ModeSettings {
            access,
            approval_policy: json!("on-request"),
            reviewer: "user",
            sandbox: "workspace-write",
            sandbox_policy: json!({"type":"workspaceWrite"}),
        },
        AccessMode::Auto => ModeSettings {
            access,
            approval_policy: json!("on-request"),
            reviewer: "auto_review",
            sandbox: "workspace-write",
            sandbox_policy: json!({"type":"workspaceWrite"}),
        },
        AccessMode::Full => ModeSettings {
            access,
            approval_policy: json!({"granular":{
                "mcp_elicitations":true,
                "request_permissions":false,
                "rules":false,
                "sandbox_approval":false,
                "skill_approval":false
            }}),
            reviewer: "user",
            sandbox: "danger-full-access",
            sandbox_policy: json!({"type":"dangerFullAccess"}),
        },
    }
}

impl ModeSettings {
    pub(crate) fn launch_flags(&self, trusted: bool) -> Vec<String> {
        vec![
            format!("approval={}", self.approval_policy),
            format!("reviewer={}", self.reviewer),
            format!("sandbox={}", self.sandbox),
            format!(
                "project-trust={}",
                if trusted { "trusted" } else { "untrusted" }
            ),
        ]
    }
}

#[derive(Deserialize)]
struct RequirementsResponse {
    requirements: Option<Requirements>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Requirements {
    allowed_approval_policies: Option<Vec<Value>>,
    allowed_approvals_reviewers: Option<Vec<String>>,
    allowed_sandbox_modes: Option<Vec<String>>,
}

impl Requirements {
    pub(crate) fn from_response(response: Option<&Value>) -> Result<Self, HarnessFailure> {
        response.map_or_else(
            || Ok(Self::default()),
            |response| {
                serde_json::from_value::<RequirementsResponse>(response.clone())
                    .map(|response| response.requirements.unwrap_or_default())
                    .map_err(|error| {
                        HarnessFailure::new(
                            code::PROTOCOL,
                            format!("invalid Codex permission requirements: {error}"),
                        )
                    })
            },
        )
    }

    fn allows_sandbox(&self, sandbox: &str) -> bool {
        self.allowed_sandbox_modes
            .as_ref()
            .is_none_or(|modes| modes.iter().any(|mode| mode == sandbox))
    }

    fn settings_for(&self, access: AccessMode) -> Option<ModeSettings> {
        let mut settings = mode_settings(access);
        if self
            .allowed_approval_policies
            .as_ref()
            .is_some_and(|policies| {
                !policies
                    .iter()
                    .any(|policy| allows_approval(policy, &settings.approval_policy))
            })
        {
            return None;
        }
        if self
            .allowed_approvals_reviewers
            .as_ref()
            .is_some_and(|reviewers| {
                !reviewers.iter().any(|reviewer| {
                    reviewer == settings.reviewer
                        || (reviewer == "guardian_subagent" && settings.reviewer == "auto_review")
                })
            })
        {
            return None;
        }
        if !self.allows_sandbox(settings.sandbox) {
            if access != AccessMode::Confirm || !self.allows_sandbox("read-only") {
                return None;
            }
            settings.sandbox = "read-only";
            settings.sandbox_policy = json!({"type":"readOnly"});
        }
        Some(settings)
    }

    pub(crate) fn supported_modes(&self) -> Option<Vec<AccessMode>> {
        if self.allowed_approval_policies.is_none()
            && self.allowed_approvals_reviewers.is_none()
            && self.allowed_sandbox_modes.is_none()
        {
            return None;
        }
        Some(
            [
                AccessMode::Confirm,
                AccessMode::AutoAcceptEdits,
                AccessMode::Auto,
                AccessMode::Full,
            ]
            .into_iter()
            .filter(|access| self.settings_for(*access).is_some())
            .collect(),
        )
    }

    pub(crate) fn resolve(&self, access: AccessMode) -> Result<ModeSettings, HarnessFailure> {
        self.settings_for(access)
            .or_else(|| self.settings_for(AccessMode::Confirm))
            .ok_or_else(|| {
                HarnessFailure::new(
                    code::POLICY_UNAVAILABLE,
                    "Codex's managed policy blocks this permission mode. Choose an available mode in Permissions or contact your administrator.",
                )
            })
    }
}

fn allows_approval(allowed: &Value, requested: &Value) -> bool {
    if allowed == requested {
        return true;
    }
    // Older app-servers omit the optional false flags in granular policies.
    let mut allowed = allowed.clone();
    if let Some(granular) = allowed.get_mut("granular").and_then(Value::as_object_mut) {
        for name in ["request_permissions", "skill_approval"] {
            granular.entry(name).or_insert(Value::Bool(false));
        }
    }
    &allowed == requested
}

pub(crate) fn permission_override_failure(failure: HarnessFailure) -> HarnessFailure {
    if failure.code == code::HARNESS
        && failure.message.contains("not in the allowed set")
        && [
            "`sandbox_mode`",
            "`approval_policy`",
            "`approvals_reviewer`",
        ]
        .iter()
        .any(|field| failure.message.contains(field))
    {
        return HarnessFailure::new(
            code::POLICY_UNAVAILABLE,
            format!(
                "Codex's managed policy rejected this permission mode. Choose an available mode in Permissions and try again.\n\n{}",
                failure.message,
            ),
        );
    }
    failure
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reviewer_requirements_control_discovery_and_supervised_fallback() {
        let unrestricted = Requirements::from_response(Some(&json!({"requirements": {}}))).unwrap();
        assert_eq!(unrestricted.supported_modes(), None);
        assert_eq!(
            unrestricted.resolve(AccessMode::Auto).unwrap().reviewer,
            "auto_review"
        );

        let requirements = |reviewer: &str| {
            Requirements::from_response(Some(&json!({
                "requirements": {"allowedApprovalsReviewers": [reviewer]}
            })))
            .unwrap()
        };
        let user = requirements("user");
        assert_eq!(
            user.supported_modes().unwrap(),
            [
                AccessMode::Confirm,
                AccessMode::AutoAcceptEdits,
                AccessMode::Full,
            ]
        );
        assert_eq!(
            user.resolve(AccessMode::Auto).unwrap().access,
            AccessMode::Confirm
        );

        for reviewer in ["auto_review", "guardian_subagent"] {
            let auto = requirements(reviewer);
            assert_eq!(auto.supported_modes().unwrap(), [AccessMode::Auto]);
            assert_eq!(
                auto.resolve(AccessMode::Auto).unwrap().reviewer,
                "auto_review"
            );
            assert_eq!(
                auto.resolve(AccessMode::Full).unwrap_err().code,
                code::POLICY_UNAVAILABLE
            );
        }
    }
}
