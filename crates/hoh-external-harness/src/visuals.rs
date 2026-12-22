//! The native window owns the visual runtime. No changes to the user's global
//! MCP servers, discovery processes or headless CLI sessions.
use serde_json::{Value, json};
use std::path::PathBuf;

pub const SERVER: &str = "atelier_visuals";
pub const INSTRUCTIONS: &str = concat!(
    "For an in-chat visual (including a mock chart, a graph, a diagram or a comparison), ",
    "use the atelier_visuals tools html_preview and then html_render. Pass the same ",
    "self-contained HTML inline to both. Inspect the preview and fix issues before publishing. ",
    "For charts use a responsive graphic with hover and tap values and the chat theme. ",
    "The reader sees html_render directly in the conversation above your reply. ",
    "Do not substitute text bars, a code block, a screenshot or a file link. ",
    "Do not start a server or open a browser to show the result. Respect explicit requests ",
    "for a different format, a standalone file or no HTML."
);

pub fn server(session_id: &str, full_access: bool) -> Option<Value> {
    if std::env::var("HOH_CHAT_HTML_PREVIEW").as_deref() != Ok("1") {
        return None;
    }
    let node = PathBuf::from(std::env::var_os("HOH_VISUAL_NODE")?);
    let worker = PathBuf::from(std::env::var_os("HOH_VISUAL_WORKER")?);
    let home = PathBuf::from(std::env::var_os("DSH_HOME")?);
    if !home.is_absolute()
        || ![&node, &worker]
            .iter()
            .all(|p| p.is_absolute() && p.is_file())
    {
        return None;
    }
    let access = if full_access { "full" } else { "inline" };
    Some(json!({
        "command": node,
        "args": [worker, home.join("visuals"), session_id, access],
        "env": { "ELECTRON_RUN_AS_NODE": "1" }
    }))
}

/// Keep page source and PNG previews out of session events. The tool result
/// supplies the durable visual reference, not the invocation's arguments.
pub fn action(tool: &str, args: &Value) -> Option<crate::HarnessAction> {
    let input = match tool {
        "html_render" => json!({"title":args["title"], "height":args["height"]}),
        "html_preview" => json!({"width":args["width"], "appearance":args["appearance"]}),
        _ => return None,
    };
    Some(crate::HarnessAction::Tool {
        name: format!("mcp__{SERVER}__{tool}"),
        input,
    })
}
