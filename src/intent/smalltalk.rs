//! Port of `lifeline-ts/src/intent/smalltalk.ts` (50 lines of TypeScript).
//!
//! Conversation without a model, or when the model is down. Not a chatbot:
//! just enough to acknowledge, defer, greet and close like a person, so the
//! user never gets a wall of commands for saying "later" or "thanks".

use crate::prelude::*;

use crate::base::voice::accent;
use crate::intent::capabilities::{intro, overview};
/// `export { PERSONAS }`
pub use crate::intent::persona::personas;

/// `a[Math.floor(Math.random() * a.length)]`
fn pick(a: &[&str]) -> String {
    a[rand::random_range(0..a.len())].to_string()
}

type Reply = fn(Option<&str>, &Caps) -> String;

fn rules() -> [(&'static JsRegex, Reply); 17] {
    [
        (js_re!(r"^(?:hi|hey|hello|yo|hiya|good (?:morning|afternoon|evening)|gm|morning|how far)\b[^?]*$", "i"), |n, _| {
            let sp = n.map(|n| format!(" {n}")).unwrap_or_default();
            pick(&[&format!("Hey{sp}. What's on your mind?"), "Hi. I'm here.", &format!("Hello{sp}. What do you need kept?")])
        }),
        (js_re!(r"^(?:thanks|thank you|thx|ty|cheers|appreciate it|appreciated)\b", "i"), |_, _| pick(&["Anytime.", "Of course.", "That's what I'm for."])),
        (js_re!(r"\b(?:later|not now|another time|skip this|maybe later|hold (?:that|this)|leave it|not yet|in a bit)\b", "i"), |_, _| {
            pick(&["Sure. Whenever you're ready.", "No rush. I'll be here.", "Fine by me. Say the word when you want to pick it up."])
        }),
        (js_re!(r"^(?:what'?s good|wagwan|how far|what'?s happening|what'?s new|what'?s popping)\b[?!. ]*$", "i"), |_, _| {
            pick(&["All quiet on my side. What's on yours?", "Not much, I'm keeping your day. What do you need?", "Same as ever. What are we sorting out?"])
        }),
        (js_re!(r"^(?:i(?:'m| am) (?:good|fine|great|okay|ok|well|alright)|(?:all )?good|fine|not bad)[,.! ]+(?:and |how about |what about )?(?:you|u|yourself)\b[?!. ]*$", "i"), |_, _| {
            pick(&["Good to hear. Steady here, thanks for asking. Anything you want kept today?", "Glad. I'm well, keeping your list warm. What's next?"])
        }),
        (js_re!(r"^(?:how are you|how'?s it going|you good|wyd|what'?s up|sup|how are things)\b", "i"), |_, _| {
            pick(&["Steady. Keeping your day warm. You?", "All good here. What's next?", "Quiet on my end. Nothing's on fire."])
        }),
        (js_re!(r"^(?:ok|okay|k|cool|nice|great|alright|sounds good|fine|got it|noted|perfect|sweet)\b[.!]?$", "i"), |_, _| pick(&["Good.", "Right.", "Okay."])),
        (js_re!(r"^(?:bye|goodbye|good night|gn|night|see you|talk later|ttyl|off to bed)\b", "i"), |_, _| {
            pick(&["Rest well. Reminders still ring.", "Later. I've got the list.", "Night."])
        }),
        (js_re!(r"^(?:who are you|what are you)\b", "i"), |_, _| intro()),
        (js_re!(r"^(?:what can you do|what do you do|what is this)\b", "i"), |n, _| overview(n)),
        (js_re!(r"^(?:what'?s my name|who am i)\b", "i"), |n, _| match n {
            Some(n) => format!("You're {n}. Or that's what you told Telegram, anyway."),
            None => "You haven't told me. Say \"my name is ...\" and I'll keep it.".to_string(),
        }),
        (js_re!(r"^(?:yes|yeah|yep|no|nope|nah)\b[.!]?$", "i"), |_, _| {
            pick(&["Nothing's waiting on a yes or no right now. What did you mean?", "Nothing pending. Say what you'd like."])
        }),
        (js_re!(r"^(?:sorry|my bad|oops|apologies)\b", "i"), |_, _| "No harm done.".to_string()),
        (js_re!(r"^(?:i(?:'m| am) (?:good|fine|great|okay|ok|well|alright|doing (?:good|well|fine))|doing (?:good|well|fine)|not bad|all good)\b[^?]*$", "i"), |_, _| {
            pick(&["Good to hear. Anything you want me to keep for you today?", "Glad. Say the word if there's something to remember.", "Good. I'm here when you need something kept."])
        }),
        (js_re!(r"^(?:lol|haha|lmao|rofl|😂|🤣)", "i"), |_, _| pick(&["Ha.", "Glad it landed."])),
        (js_re!(r"^(?:love you|you'?re the best|good bot|well done|nice one)\b", "i"), |_, _| pick(&["Careful, I'll get ideas.", "Noted, and returned.", "I try."])),
        (js_re!(r"^(?:are you (?:a )?(?:bot|robot|ai|human|real))\b", "i"), |_, _| "A bot, with a tortoise for a face. The memory is real, though.".to_string()),
    ]
}

/// `smalltalk(text, prefs = {}, name?)`
pub fn smalltalk(text: &str, prefs: &Map<String, Value>, name: Option<&str>) -> Option<String> {
    let t = js_trim(text);
    let voice = prefs.get("persona").and_then(Value::as_str).unwrap_or("plain");
    let first = name.filter(|n| !n.is_empty()).map(|n| n.split(' ').next().unwrap_or("")).filter(|f| !f.is_empty());
    for (re, f) in rules() {
        if let Some(m) = re.exec(t) {
            return Some(accent(&f(first, &m), Some(voice)));
        }
    }
    None
}

/// When nothing understood the message. Short, human, no command wall.
pub fn did_not_catch(model_down: bool) -> String {
    if model_down {
        return pick(&["I didn't catch that, and I can't hold a free conversation right now. Plain asks still work: a reminder, a list, something to track or spend. /doctor shows what's wrong.", "Conversation is down on my side for the moment. I can still do the practical things if you say them plainly. /help has examples."]);
    }
    pick(&["I didn't catch that. Say it another way?", "Not sure what you'd like me to do with that. Try it plainly, or ask me \"can you ...\" and I'll tell you."])
}
