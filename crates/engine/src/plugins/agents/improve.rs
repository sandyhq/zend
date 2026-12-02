//! Improve prompt, as plugins reach it: `improve_prompt { chat, draft }`,
//! `improve_prompt_available { chat }` and `improve_prompt_cancel { chat }`
//! under `prompts.improve`. A thin caller of [`HiddenForks`]: the draft goes
//! into one fixed instruction, the primitive runs it on a hidden fork of the
//! chat (its context, its model, its cache) and its text comes back. Nothing
//! is kept and no chat is touched.
//!
//! **Whose chat.** The primitive answers with text drawn from a chat's whole
//! transcript, so the op must not be a way to read any chat: it runs only on
//! the chat the window shows (the window says which, outside what the plugin
//! passes), or for a plugin that may also read messages (`messages.read`).
//! Cancelling needs the permission only: it ends a run, it reads nothing.
//!
//! **This device's chats only.** A `device` in the call is refused; a chat on
//! another device is refused with the primitive's own reason.

use crate::hidden_fork::{DEFAULT_MAX_BYTES, DEFAULT_TIMEOUT, HiddenForkError, HiddenForkRequest, HiddenForks};

use super::*;

/// The permission the ops need.
pub const IMPROVE: &str = "prompts.improve";
const MESSAGES_READ: &str = "messages.read";

/// The longest draft, and the longest reply, in bytes.
pub const MAX_DRAFT_BYTES: usize = DEFAULT_MAX_BYTES;

/// The ops, as `call` names them.
pub fn is_improve_op(op: &str) -> bool {
    matches!(op, "improve_prompt" | "improve_prompt_available" | "improve_prompt_cancel")
}

/// The one instruction the fork is given, with `draft` in it.
fn instruction(draft: &str) -> String {
    format!(
        "Rewrite the draft below, which is the message I am about to send you next, so that it is \
         clear, specific and complete. Use what you know from this conversation. Keep my intent, \
         my language and my tone; add nothing I did not ask for and drop nothing I did. Answer \
         with the rewritten message only: no preface, no quotes, no explanation, no tool calls.\n\n\
         <draft>\n{draft}\n</draft>"
    )
}

/// The primitive's refusal or failure, as an op's.
fn refused(error: HiddenForkError) -> Refused {
    let message = error.to_string();
    let reason = match &error {
        HiddenForkError::Refused(refusal) => refusal.reason,
        HiddenForkError::Busy => "busy",
        HiddenForkError::Timeout => "timeout",
        HiddenForkError::Cancelled => "cancelled",
        HiddenForkError::TooLong { .. } => reason::TOO_LONG,
        HiddenForkError::Unreachable(_) => "unreachable",
        HiddenForkError::TooBig(_) => "too_big",
        HiddenForkError::ToolAttempted(_) => "tool_attempted",
        HiddenForkError::Failed(_) => reason::FAILED,
    };
    Refused::new(reason, message)
}

impl Agents {
    /// The engine's hidden forks (it makes them after the plugins, so they
    /// are given here once they exist).
    pub fn set_hidden_forks(&self, forks: HiddenForks) {
        *lock(&self.inner.forks) = Some(forks);
    }

    /// `op` of `plugin`, which holds `grant`, in a window showing `shown`.
    pub(super) async fn improve(&self, grant: &Grant, op: &str, args: &Json, shown: Option<&str>) -> Result<Json, Refused> {
        if !grant.allows(IMPROVE) {
            return Err(Refused::new(
                reason::NOT_ALLOWED,
                format!(
                    "{} wasn't allowed to rewrite text with a chat's context on this device (it needs \"{IMPROVE}\")",
                    grant.name
                ),
            ));
        }
        if args.get("device").is_some_and(|d| !d.is_null()) {
            return Err(Refused::new(reason::BAD_CALL, "Improving a prompt works on this device's chats only: leave out the device"));
        }
        let chat = args.get("chat").and_then(Json::as_str).unwrap_or_default();
        if chat.is_empty() {
            return Err(Refused::new(reason::BAD_CALL, "Say which chat"));
        }
        let forks = lock(&self.inner.forks)
            .clone()
            .ok_or_else(|| Refused::new(reason::FAILED, "Improving a prompt isn't available on this device"))?;
        if op == "improve_prompt_cancel" {
            return Ok(json!({ "cancelled": forks.cancel(chat) }));
        }
        if shown != Some(chat) && !grant.allows(MESSAGES_READ) {
            return Err(Refused::new(
                reason::NOT_SHOWN,
                format!("{} may improve a prompt only in the chat that is shown (or with \"{MESSAGES_READ}\")", grant.name),
            ));
        }
        if op == "improve_prompt_available" {
            return forks
                .available(chat)
                .map(|()| json!({ "available": true }))
                .map_err(|refusal| Refused::new(refusal.reason, refusal.message));
        }
        let draft = args
            .get("draft")
            .and_then(Json::as_str)
            .ok_or_else(|| Refused::new(reason::BAD_CALL, "Give the draft as text"))?;
        if draft.trim().is_empty() {
            return Err(Refused::new(reason::BAD_CALL, "There is no draft to improve"));
        }
        if draft.len() > MAX_DRAFT_BYTES {
            return Err(Refused::new(
                reason::TOO_LONG,
                format!("The draft is {} bytes; at most {MAX_DRAFT_BYTES} can be improved", draft.len()),
            ));
        }
        let instruction = instruction(draft);
        let reply = forks
            .run(HiddenForkRequest {
                chat_id: chat,
                instruction: &instruction,
                timeout: DEFAULT_TIMEOUT,
                max_bytes: MAX_DRAFT_BYTES,
                cancel: Default::default(),
            })
            .await
            .map_err(refused)?;
        Ok(json!(reply.text))
    }
}
