//! ACP `session/update` notifications and permission requests as the
//! engine's chat events. Pure state machine: the caller feeds it decoded
//! JSON and sends what it returns.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::agent::session::{EngineEvent, PermissionChoice, PermissionRequest};
use crate::agent::tool_summary::live_title;

/// Folds one turn's updates into [`EngineEvent`]s.
#[derive(Default)]
pub struct UpdateTranslator {
    /// The open message's accumulated text.
    text: String,
    thinking_open: bool,
    /// Tool call ids a row exists for.
    tools: HashSet<String>,
    /// The last whole message, which becomes the turn's text.
    last_confirmed: String,
    /// What each tool call has said about itself so far, for a permission
    /// request that names the call and little else.
    known: HashMap<String, ToolInfo>,
}

/// A tool call's own description, merged over its updates.
#[derive(Default, Clone)]
struct ToolInfo {
    title: String,
    kind: String,
    raw_input: Option<Value>,
    paths: Vec<String>,
}

impl ToolInfo {
    /// Overwrite with whatever `value` (an update or a request's `toolCall`)
    /// carries.
    fn merge(&mut self, value: &Value) {
        if let Some(title) = value.get("title").and_then(Value::as_str)
            && !title.is_empty()
        {
            self.title = title.to_string();
        }
        if let Some(kind) = value.get("kind").and_then(Value::as_str) {
            self.kind = kind.to_string();
        }
        if let Some(input) = value.get("rawInput").filter(|input| !input.is_null()) {
            self.raw_input = Some(input.clone());
        }
        let paths: Vec<String> = value
            .get("locations")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|location| location.get("path").and_then(Value::as_str))
            .map(str::to_string)
            .collect();
        if !paths.is_empty() {
            self.paths = paths;
        }
    }
}

impl UpdateTranslator {
    /// The last message the agent finished this turn.
    pub fn last_text(&self) -> &str {
        &self.last_confirmed
    }

    /// Fold one `params.update` object.
    pub fn update(&mut self, update: &Value) -> Vec<EngineEvent> {
        let kind = update.get("sessionUpdate").and_then(Value::as_str);
        let mut events = Vec::new();
        match kind {
            Some("agent_thought_chunk") => {
                self.close_text(&mut events);
                if !self.thinking_open {
                    self.thinking_open = true;
                    events.push(EngineEvent::ThinkingStarted);
                }
            }
            Some("agent_message_chunk") => {
                self.close_thinking(&mut events);
                if let Some(chunk) = text_of(update.get("content")) {
                    self.text.push_str(&chunk);
                    events.push(EngineEvent::TextStreaming {
                        text: self.text.clone(),
                    });
                }
            }
            Some("tool_call" | "tool_call_update") => {
                self.close_thinking(&mut events);
                self.close_text(&mut events);
                if let Some(id) = update.get("toolCallId").and_then(Value::as_str) {
                    self.known.entry(id.to_string()).or_default().merge(update);
                }
                self.open_tool(update, &mut events);
                self.finish_tool(update, &mut events);
            }
            _ => {}
        }
        events
    }

    /// The turn ended: confirm the open message and close an open thinking
    /// block.
    pub fn finish(&mut self) -> Vec<EngineEvent> {
        let mut events = Vec::new();
        self.close_thinking(&mut events);
        self.close_text(&mut events);
        events
    }

    fn close_thinking(&mut self, events: &mut Vec<EngineEvent>) {
        if self.thinking_open {
            self.thinking_open = false;
            events.push(EngineEvent::ThinkingFinished);
        }
    }

    fn close_text(&mut self, events: &mut Vec<EngineEvent>) {
        if self.text.is_empty() {
            return;
        }
        let text = std::mem::take(&mut self.text);
        self.last_confirmed.clone_from(&text);
        events.push(EngineEvent::TextConfirmed { text });
    }

    fn open_tool(&mut self, update: &Value, events: &mut Vec<EngineEvent>) {
        let Some(id) = update.get("toolCallId").and_then(Value::as_str) else {
            return;
        };
        if !self.tools.insert(id.to_string()) {
            return;
        }
        let name = tool_name(
            update.get("kind").and_then(Value::as_str),
            update.get("name").and_then(Value::as_str),
        );
        let title = live_title(&name, "");
        events.push(EngineEvent::ToolStarted {
            id: id.to_string(),
            name,
            title,
        });
    }

    fn finish_tool(&mut self, update: &Value, events: &mut Vec<EngineEvent>) {
        let Some(id) = update.get("toolCallId").and_then(Value::as_str) else {
            return;
        };
        let is_error = match update.get("status").and_then(Value::as_str) {
            Some("completed") => false,
            Some("failed") => true,
            _ => return,
        };
        events.push(EngineEvent::ToolFinished {
            id: id.to_string(),
            output: tool_output(update),
            is_error,
        });
    }
}

/// The chat tool name a tool call's kind stands for. The chat titles a row
/// from its name, so the kind picks the closest of the names it knows.
fn tool_name(kind: Option<&str>, name: Option<&str>) -> String {
    match kind {
        Some("read") => "Read",
        Some("edit") => "Edit",
        Some("delete" | "move") => "Bash",
        Some("search") => "Grep",
        Some("execute") => "Bash",
        Some("fetch") => "WebFetch",
        Some("think") => "TodoWrite",
        _ => return name.unwrap_or("tool").to_string(),
    }
    .to_string()
}

/// The text of one content block, when it is a text block.
fn text_of(block: Option<&Value>) -> Option<String> {
    let block = block?;
    if block.get("type").and_then(Value::as_str) != Some("text") {
        return None;
    }
    block
        .get("text")
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// A finished tool call's output: its text content, one line per diff, else
/// its raw output as text.
fn tool_output(update: &Value) -> String {
    let mut parts: Vec<String> = Vec::new();
    for item in update
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        match item.get("type").and_then(Value::as_str) {
            Some("content") => parts.extend(text_of(item.get("content"))),
            Some("diff") => {
                if let Some(path) = item.get("path").and_then(Value::as_str) {
                    parts.push(format!("Changed {path}"));
                }
            }
            _ => {}
        }
    }
    if parts.is_empty() {
        match update.get("rawOutput") {
            Some(Value::String(text)) => parts.push(text.clone()),
            Some(Value::Null) | None => {}
            Some(other) => parts.push(other.to_string()),
        }
    }
    parts.join("\n")
}

impl UpdateTranslator {
    /// A `session/request_permission` request as the app's confirmation
    /// question, filled in from what the tool call said earlier when the
    /// request itself is sparse. `None` when it has no options to choose
    /// from. The question always says something about the action.
    pub fn permission_request(
        &self,
        request_id: &str,
        params: &Value,
    ) -> Option<PermissionRequest> {
        let choices: Vec<PermissionChoice> = params
            .get("options")?
            .as_array()?
            .iter()
            .filter_map(|option| {
                let kind = option.get("kind").and_then(Value::as_str).unwrap_or("");
                Some(PermissionChoice {
                    id: option.get("optionId")?.as_str()?.to_string(),
                    label: option.get("name")?.as_str()?.to_string(),
                    allows: kind.starts_with("allow"),
                })
            })
            .collect();
        if choices.is_empty() {
            return None;
        }
        let call = params.get("toolCall");
        let mut info = call
            .and_then(|call| call.get("toolCallId"))
            .and_then(Value::as_str)
            .and_then(|id| self.known.get(id))
            .cloned()
            .unwrap_or_default();
        if let Some(call) = call {
            info.merge(call);
        }
        let detail = match &info.raw_input {
            Some(input) => raw_input_text(input),
            None => info.paths.join("\n"),
        };
        let title = if !info.title.is_empty() {
            info.title.clone()
        } else {
            kind_phrase(&info.kind).to_string()
        };
        Some(PermissionRequest {
            request_id: request_id.to_string(),
            title,
            detail,
            choices,
        })
    }
}

/// What a tool kind does, for a request that gave no title.
fn kind_phrase(kind: &str) -> &'static str {
    match kind {
        "read" => "Read files",
        "edit" => "Change files",
        "delete" => "Delete files",
        "move" => "Move files",
        "search" => "Search",
        "execute" => "Run a command",
        "fetch" => "Fetch from the web",
        "think" => "Think",
        _ => "An action the agent did not describe",
    }
}

/// What the agent is about to run, shown in full under the question: the
/// command of an execute call, else the input as JSON.
fn raw_input_text(input: &Value) -> String {
    match input {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        other => other
            .get("command")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| other.to_string()),
    }
}
