//! Port of `lifeline-ts/src/modules/identity.ts` (36 lines of TypeScript).
//!
//! "What model are you?" lifeline is lifeline. It runs on several models from different labs, routed by task, so no
//! single name is the honest answer, and it doesn't name them. Said warmly, with what it can tell you instead.
//! The model is told the same (src/intent/model.ts), and a reply where a model names itself is put right (keepIdentity).
#![allow(unused_imports)]

use crate::base::plugins::{add_examples, add_rules};
use crate::prelude::*;

const LINES: [&str; 3] = [
    "I'm lifeline. Under the hood I'm not one model: a few from different labs, picked per task. Quick ones for quick things, stronger ones when something needs thinking, plus my own rules and tools around them. Which one answers changes from message to message, so there's no single honest name to give, and I keep the mix to myself.",
    "Just lifeline. I'm built on a mix of models that take turns depending on what you ask, with my own memory and tools tying it together, so it's always the same me you're talking to. The names of the parts stay in the kitchen.",
    "I'm lifeline, made of several models working as one. A light one handles the quick stuff, a heavier one does the thinking, and the switch happens without you noticing. I don't name them, but I'm happy to tell you what I keep, what I never do, and what I can help with.",
];

fn engine_action() -> Action {
    Action::new("about.engine", 1, r#"The person asks which AI model, LLM, provider or company powers lifeline (ChatGPT? Claude? Gemini? GPT?). Answer as lifeline, without naming any."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#).run(|_a, ctx| async move {
        let i = (ctx.now.timestamp_millis().div_euclid(60_000)).unsigned_abs() as usize % LINES.len();
        Ok(ActionResult::reply(format!("{}\n\nWhat I can say: you're talking to lifeline wherever you reach me, with one memory, and nothing spends money or reaches anyone without your yes.", LINES[i])))
    })
}

macro_rules! names {
    () => {
        r"(?:chat\s?gpt|gpt[-\s]?\d*[\w.-]*|claude|gemini|llama|grok|mistral|deepseek|qwen|copilot|openai|anthropic|google|meta|groq)"
    };
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    crate::policy::registry::register(vec![engine_action()]);

    add_rules(vec![
        rule(
            js_re!(r"^(?:(?:so|ok|hey|lifeline|pip)[,\s]+)?(?:what|which)\s+(?:ai|a\.i\.|llm|model|language model|large language model|engine|brain)\s+(?:are you|do you (?:use|run on)|is (?:this|behind (?:this|you))|powers (?:you|this)|are you (?:built|running) on|runs you)\??$", "i"),
            |_| Some(Intent::bare("about.engine")),
        ),
        rule(
            js_re!(
                concat!(
                    r"^(?:(?:so|ok|hey|lifeline|pip)[,\s]+)?(?:are you|is this|r u|you'?re)\s+(?:just\s+|actually\s+|really\s+)?(?:a\s+)?",
                    names!(),
                    r"(?:\s+\w+)?(?:\s+(?:or\s+)?",
                    names!(),
                    r"(?:\s+\w+)?)*\??$"
                ),
                "i"
            ),
            |_| Some(Intent::bare("about.engine")),
        ),
        rule(
            js_re!(r"^(?:who|what)\s+(?:made|built|trained|created|powers|runs)\s+(?:you|this|lifeline)\??$|^(?:what(?:'s| is) your (?:model|llm|engine|underlying model)|what are you (?:built|running|based) on|which llm)\??$", "i"),
            |_| Some(Intent::bare("about.engine")),
        ),
    ]);
    add_examples("about.engine", &["what model are you?", "are you chatgpt?", "is this claude or gemini", "what llm do you use", "who built you"]);
}
