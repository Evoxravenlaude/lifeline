//! Port of `lifeline-ts/src/intent/agent.ts` (63 lines of TypeScript).
//!
//! Several steps for one message. Before this, a model could do one thing per message: "cancel the bank reminder and
//! add Bunmi's birthday" did only the first. Now the model acts, sees what happened, and acts again, up to four
//! times, then says what's left to say (or nothing, when each action's own reply already covers it).
//!
//! Safety is unchanged, because every step goes through the policy engine exactly like a single action does:
//! - anything that needs a yes (money, deleting an account, reaching another person) stops the loop right there and
//!   shows the usual Yes / No; nothing after it runs until they answer, and they can ask again afterwards;
//! - a question back to them ("when should I...?") stops the loop and waits for the answer;
//! - a refusal or an error stops it and says so.
//!
//! The model only ever sees what an action said (its reply), as information for this message. Nothing is saved
//! from the loop's scratch work, so no "[did x]" note can leak into later turns.

use crate::prelude::*;

/// `StepReply extends Attachment { text; buttons?; action? }`: buttons and action live in `att`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StepReply { pub text: String, pub att: Attachment }
/// What the handler reports back after running one step. `stop`: hand this reply to the person now and end the loop.
#[derive(Debug, Clone, PartialEq)]
pub struct StepResult { pub stop: bool, pub reply: StepReply, pub changed: bool }
pub type ToolRunner = Arc<dyn Fn(String, Map<String, Value>) -> BoxFuture<'static, Result<StepResult>> + Send + Sync>;
pub const MAX_STEPS: usize = 4;

/// Actions that only look (a list, a search, a status): their replies inform the next step and aren't shown on their own.
fn look() -> &'static JsRegex {
    js_re!(r"(?:^|\.)(?:list|show|search|find|get|status|next|check|view|summary|today|deep|recap|week|lookup|scan|quote|price|rate|times|due|upcoming|balance|portfolio)$|^(?:weather|fx|web\.search|research\.deep|images\.find)$")
}
pub fn looks_only(action: &str) -> bool { look().test(action) }

/// Whether one more model call is worth it after this step. A plain "remind me at 9" is done after one action, and
/// asking the model again would only add a second or two and some cost. Keep going when the message has more than
/// one ask in it, or when the step only looked and the message wants something done with what it found.
pub fn wants_more(action: &str, text: &str) -> bool {
    let t = text.to_lowercase();
    let doing = js_re!(r"\b(?:cancel|delete|remove|drop|move|change|reschedule|push|remind|add|set|book|send|email|log|track|mark|tick|follow|stop|turn|make|create|save|plan|pay|split|draft)\b");
    if looks_only(action) {
        return doing.test(&t) || js_re!(r"\b(?:then|and|so)\b").test(&t);
    }
    js_re!(r"\b(?:and then|then|also|after that|as well|plus)\b|\band\s+(?:also\s+)?(?:cancel|delete|remove|drop|move|change|remind|add|set|book|send|email|log|track|mark|follow|make|create|save|tell|show|what)\b|[,;]\s*(?:and\s+)?(?:cancel|delete|remove|drop|move|change|remind|add|set|book|send|email|log|track|mark|follow|make|create|save)\b").test(&t)
}

/// One finished step, as `progressNote` sees it.
pub struct Said { pub action: String, pub said: String }

/// The note the model gets on its next step: what this message has done so far, as information, not as a turn of its own.
pub fn progress_note(done: &[Said]) -> String {
    let mut lines = vec!["[What you've already done for this message. Information for you; the person sees each action's own reply.]".to_string()];
    for (i, d) in done.iter().enumerate() {
        let said = js_re!(r"\s+", "g").replace(&d.said, " ");
        lines.push(format!("{}. {}: {}", i + 1, d.action, js_slice(&said, 0, Some(700))));
    }
    lines.push(String::new());
    lines.push("If something they asked for is still not done, call the next tool. If everything is done and those replies say it all, reply with just DONE. Otherwise reply with a short final message (an answer from what you found, or one question). Never repeat what the replies already said.".to_string());
    lines.join("\n")
}

/// One step the loop ran: `{ action, reply, changed }`.
#[derive(Debug, Clone)]
pub struct DoneStep { pub action: String, pub reply: StepReply, pub changed: bool }

/// What the person finally sees: each change in order, then the model's last word if it added one.
pub fn assemble(steps: &[DoneStep], final_word: &str) -> StepReply {
    let shown: Vec<&DoneStep> = steps.iter().filter(|s| s.changed).collect();
    let words = js_trim(final_word);
    let final_says = if !words.is_empty() && !js_re!(r"^done\.?$", "i").test(words) { words } else { "" };
    let mut parts: Vec<String> = shown.iter().map(|s| s.reply.text.clone()).collect();
    if !final_says.is_empty() {
        parts.push(final_says.to_string());
    }
    // Only looked (a list) and nothing more to say: the look's own reply is the answer.
    if parts.is_empty() && !steps.is_empty() {
        parts.push(steps[steps.len() - 1].reply.text.clone());
    }
    let last = shown.last().copied().or(steps.last());
    let mut att = last.map(|l| l.reply.att.clone()).unwrap_or_default();
    att.action = last.map(|l| l.action.clone());
    StepReply { text: parts.join("\n\n"), att }
}
