//! Port of `lifeline-ts/src/core/webpush.ts` (229 lines of TypeScript).
//!
//! The installed app (a PWA): reminders and pings as phone and desktop notifications, for people who
//! mute or block Telegram while they focus. Standard Web Push with VAPID keys (the TS used the `web-push`
//! package; this does the same by hand: a VAPID ES256 JWT and RFC 8291 aes128gcm encryption), so it works in
//! Chrome, Edge, Firefox, Safari on the Mac, and on iPhone from iOS 16.4 once the site is added to the Home
//! Screen. See docs/APP.md.
//!
//! Each browser that says yes is one row in push_subscriptions. The person gets one "app" identity
//! (app:<user id>) while they have at least one, which is how dispatch knows to try it. Subscriptions
//! the push service says are gone (404 or 410) are dropped on the spot.
#![allow(unused_imports)]

use crate::base::dispatch::register_sender;
use crate::base::format::to_plain;
use crate::base::health::record_push;
use crate::base::plugins::add_schema;
use crate::prelude::*;
use crate::web::server::jsv::{b64_lenient, b64url, js_stringify, random_bytes, to_base36};
use std::sync::{LazyLock, Mutex};

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    add_schema("CREATE TABLE IF NOT EXISTS push_subscriptions (\n  id SERIAL PRIMARY KEY,\n  user_id INT NOT NULL REFERENCES users(id),\n  endpoint TEXT NOT NULL UNIQUE,\n  p256dh TEXT NOT NULL,\n  auth TEXT NOT NULL,\n  device TEXT,\n  created_at TIMESTAMPTZ DEFAULT now(),\n  last_ok_at TIMESTAMPTZ\n)");
    add_schema("CREATE INDEX IF NOT EXISTS push_subscriptions_user ON push_subscriptions (user_id)");
    add_schema("CREATE TABLE IF NOT EXISTS push_problems (id SERIAL PRIMARY KEY, user_id INT, name TEXT, message TEXT, browser TEXT, at TIMESTAMPTZ NOT NULL DEFAULT now())");
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushKeys { pub p256dh: String, pub auth: String }
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushSubscriptionJson { pub endpoint: String, pub keys: PushKeys }

/// web-push's `options`: TTL, urgency and vapidDetails.
#[derive(Debug, Clone, PartialEq)]
pub struct PushOptions { pub ttl: i64, pub urgency: &'static str, pub subject: String, pub public_key: String, pub private_key: String }

/// What a failed send throws: web-push's WebPushError carries the push service's status and body; anything
/// else (a bad key, a network error) has only a message.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PushError { pub status_code: Option<u16>, pub body: Option<String>, pub message: String }

/// The part of `web-push` we use. Tests pass their own.
pub type PushClient = Arc<dyn Fn(PushSubscriptionJson, String, PushOptions) -> BoxFuture<'static, std::result::Result<(), PushError>> + Send + Sync>;

static CLIENT: LazyLock<Mutex<Option<PushClient>>> = LazyLock::new(|| Mutex::new(None));
/// Tests: replace the web-push client. Pass None to go back to the real one.
pub fn use_push_client(c: Option<PushClient>) {
    *CLIENT.lock().unwrap_or_else(|e| e.into_inner()) = c;
}

fn real_client() -> PushClient {
    Arc::new(|sub, payload, options| Box::pin(async move { send_notification(&sub, &payload, &options).await }))
}

/// Push is on when all three VAPID values are set.
pub fn push_on() -> bool {
    let c = config();
    !c.vapid_public_key.is_empty() && !c.vapid_private_key.is_empty() && js_re!(r"^(mailto:|https:)").test(&c.vapid_subject) && vapid_problem().is_none()
}

/// The public key for a private key, uncompressed (65 bytes), or None when the key isn't valid for P-256.
fn public_of(private: &[u8]) -> Option<Vec<u8>> {
    use p256::elliptic_curve::sec1::ToEncodedPoint;
    let sk = p256::SecretKey::from_slice(private).ok()?;
    Some(sk.public_key().to_encoded_point(false).as_bytes().to_vec())
}

/// What's wrong with the VAPID settings, in words for /doctor, or None when they look right.
pub fn vapid_problem() -> Option<String> {
    let c = config();
    let bytes = |k: &str| js_re!(r"^[A-Za-z0-9_-]+$").test(k).then(|| b64_lenient(k));
    if c.vapid_public_key.is_empty() || c.vapid_private_key.is_empty() || c.vapid_subject.is_empty() {
        return Some("set VAPID_PUBLIC_KEY, VAPID_PRIVATE_KEY and VAPID_SUBJECT".into());
    }
    let (public, private) = (bytes(&c.vapid_public_key), bytes(&c.vapid_private_key));
    let Some(public) = public.filter(|p| p.len() == 65 && p[0] == 4) else {
        return Some("VAPID_PUBLIC_KEY doesn't look like the public key from `npx web-push generate-vapid-keys` (it should be about 87 characters, starting with B)".into());
    };
    let Some(private) = private.filter(|p| p.len() == 32) else {
        return Some("VAPID_PRIVATE_KEY doesn't look like the private key from the same command (about 43 characters)".into());
    };
    if !js_re!(r"^(mailto:\S+@\S+|https:\/\/\S+)$").test(&c.vapid_subject) {
        return Some("VAPID_SUBJECT should be mailto: and your email, like mailto:you@example.com".into());
    }
    // Both look right but come from different runs of the generator: devices subscribe fine, and then every send is refused.
    match public_of(&private) {
        None => Some("VAPID_PRIVATE_KEY isn't a valid key; generate a fresh pair with `npx web-push generate-vapid-keys`".into()),
        Some(p) if p != public => Some("VAPID_PUBLIC_KEY and VAPID_PRIVATE_KEY aren't a pair (they came from different runs of `npx web-push generate-vapid-keys`); set both from the same run".into()),
        Some(_) => None,
    }
}

/// `String(v ?? "").replace(/[^\w .,:;()'/-]/g, "").slice(0, n)`
fn clip(v: Option<&Value>, n: isize) -> String {
    let s = v.filter(|v| !v.is_null()).map(crate::web::server::jsv::js_string).unwrap_or_default();
    js_slice(&js_re!(r"[^\w .,:;()'/-]", "g").replace(&s, ""), 0, Some(n))
}

/// Why a device couldn't turn notifications on, as the browser said it ("Registration failed - push service not
/// available"). Kept for a fortnight with the browser's family only, so /doctor can show what's failing for people.
/// `p`: the posted {name, message, browser}.
pub async fn record_push_problem(db: &Db, user_id: i64, p: &Value) {
    let _ = db
        .query(
            "INSERT INTO push_problems (user_id, name, message, browser) VALUES ($1,$2,$3,$4)",
            [P::from(user_id), clip(p.get("name"), 40).into(), clip(p.get("message"), 160).into(), clip(p.get("browser"), 40).into()],
        )
        .await;
    let _ = db.query("DELETE FROM push_problems WHERE at < now() - interval '14 days'", []).await;
}

/// For /doctor: the week's failures, grouped.
pub async fn push_problems_line(db: &Db) -> Result<String> {
    let rows = db
        .query("SELECT name, message, browser, count(*)::text AS n, count(DISTINCT user_id)::text AS people FROM push_problems WHERE at > now() - interval '7 days' GROUP BY 1,2,3 ORDER BY count(*) DESC LIMIT 4", [])
        .await
        .unwrap_or_default();
    if rows.is_empty() {
        return Ok("Devices that couldn't turn notifications on this week: none.".into());
    }
    let lines: Vec<String> = rows
        .iter()
        .map(|r| {
            let people = r.string("people");
            let browser = r.string("browser");
            let message = r.string("message");
            format!(
                "  {people} {} on {}: {}{}",
                if js_number(&people) == 1.0 { "person" } else { "people" },
                if browser.is_empty() { "a browser" } else { &browser },
                r.string("name"),
                if message.is_empty() { String::new() } else { format!(" ({message})") }
            )
        })
        .collect();
    Ok(format!("Devices that couldn't turn notifications on this week:\n{}", lines.join("\n")))
}

/// The real push services (Chrome and Android, Firefox, Safari and iOS, Edge and Windows). Nothing else is ever posted to.
pub fn push_hosts() -> &'static JsRegex {
    js_re!(r"(?:^|\.)(?:fcm\.googleapis\.com|android\.googleapis\.com|updates\.push\.services\.mozilla\.com|push\.services\.mozilla\.com|push\.apple\.com|notify\.windows\.com)$", "i")
}

/// A subscription from the browser, checked: an https endpoint and the two keys, nothing else kept.
pub fn clean_subscription(raw: &Value) -> Option<PushSubscriptionJson> {
    let s = |v: Option<&Value>| v.and_then(Value::as_str).map(|x| js_trim(x).to_string()).unwrap_or_default();
    let endpoint = s(raw.get("endpoint"));
    let keys = raw.get("keys");
    let p256dh = s(keys.and_then(|k| k.get("p256dh")));
    let auth = s(keys.and_then(|k| k.get("auth")));
    if endpoint.is_empty() || js_len(&endpoint) > 1000 || p256dh.is_empty() || js_len(&p256dh) > 200 || auth.is_empty() || js_len(&auth) > 100 {
        return None;
    }
    let b64url_re = js_re!(r"^[A-Za-z0-9_-]+={0,2}$");
    if !b64url_re.test(&p256dh) || !b64url_re.test(&auth) {
        return None;
    }
    let u = url::Url::parse(&endpoint).ok()?;
    if u.scheme() != "https" || !push_hosts().test(u.host_str().unwrap_or("")) {
        return None;
    }
    Some(PushSubscriptionJson { endpoint, keys: PushKeys { p256dh, auth } })
}

pub async fn subscribe(db: &Db, user_id: i64, sub: &PushSubscriptionJson, device: Option<&str>) -> Result<()> {
    // One endpoint belongs to one browser; if someone else signed in there before, it moves to whoever is here now.
    let device: Option<String> = device.filter(|d| !d.is_empty()).map(|d| js_slice(d, 0, Some(80)));
    db.query(
        "INSERT INTO push_subscriptions (user_id, endpoint, p256dh, auth, device) VALUES ($1,$2,$3,$4,$5)\n     ON CONFLICT (endpoint) DO UPDATE SET user_id=EXCLUDED.user_id, p256dh=EXCLUDED.p256dh, auth=EXCLUDED.auth, device=EXCLUDED.device",
        [P::from(user_id), P::from(&sub.endpoint), P::from(&sub.keys.p256dh), P::from(&sub.keys.auth), P::from(device)],
    )
    .await?;
    db.query(
        "INSERT INTO identities (user_id, channel, external_id) VALUES ($1,'app',$2) ON CONFLICT (channel, external_id) DO UPDATE SET user_id=EXCLUDED.user_id, verified=true",
        [P::from(user_id), P::from(format!("app:{user_id}"))],
    )
    .await?;
    tidy_identity(db, None).await
}

pub async fn unsubscribe(db: &Db, user_id: i64, endpoint: &str) -> Result<()> {
    db.query("DELETE FROM push_subscriptions WHERE user_id=$1 AND endpoint=$2", [P::from(user_id), P::from(endpoint)]).await?;
    tidy_identity(db, Some(user_id)).await
}

/// No subscriptions left means no "app" identity, so dispatch moves straight on.
async fn tidy_identity(db: &Db, user_id: Option<i64>) -> Result<()> {
    let user_id = user_id.filter(|u| *u != 0);
    let sql = format!(
        "DELETE FROM identities i WHERE i.channel='app' {} AND NOT EXISTS (SELECT 1 FROM push_subscriptions p WHERE p.user_id=i.user_id)",
        if user_id.is_some() { "AND i.user_id=$1" } else { "" }
    );
    let params: Vec<P> = user_id.map(|u| vec![P::from(u)]).unwrap_or_default();
    db.query(&sql, params).await?;
    Ok(())
}

pub async fn devices_of(db: &Db, user_id: i64) -> Result<i64> {
    let row = db.one("SELECT count(*)::text AS n FROM push_subscriptions WHERE user_id=$1", [P::from(user_id)]).await?;
    Ok(row.map(|r| js_number(&r.string("n"))).unwrap_or(0.0) as i64)
}

fn button_data(reply: &Reply) -> Vec<&str> {
    reply.att.buttons.as_deref().unwrap_or(&[]).iter().map(|b| b.data.as_str()).collect()
}

/// Which page a notification opens: doses on Health, reminders and anything waiting on Today, the rest in Chat.
pub fn view_for(reply: &Reply) -> &'static str {
    let data = button_data(reply).join(" ");
    if js_re!(r"\bmed:").test(&data) {
        return "health";
    }
    if js_re!(r"\b(?:rem|confirm|cancel):").test(&data) {
        return "today";
    }
    "chat"
}

/// Notifications show on lock screens, where anyone nearby can read them. Health, cycle, mood, quitting, grief,
/// safety and remembered facts never appear there in full: the notification says what sort of thing it is and
/// the details wait inside the app. The morning brief shows its first line only (its other lines carry doses and the cycle).
pub fn private_body(reply: &Reply) -> Option<&'static str> {
    let kind = reply.kind.as_deref().unwrap_or("");
    let data = button_data(reply);
    if kind == "medication" || data.iter().any(|d| d.starts_with("med:")) {
        return Some("A medication reminder. Open lifeline for the details.");
    }
    if kind.starts_with("safety") || data.iter().any(|d| d.starts_with("sf:")) {
        return Some("A safety message from lifeline. Open it to read.");
    }
    if js_re!(r"^(?:medication|cycle|measure|memory|safety|well(?:_|$))").test(kind) || data.iter().any(|d| js_re!(r"^(?:med|sf|wb):").test(d)) {
        return Some("Something private from lifeline. Open it to read.");
    }
    None
}

/// What the service worker shows. At most two buttons, since that's what most platforms allow.
pub fn notification_for(reply: &Reply) -> Value {
    let hidden = private_body(reply);
    let plain = js_re!(r"\n{3,}", "g").replace(&to_plain(&reply.text), "\n\n");
    let plain = js_trim(&plain).to_string();
    let body = match hidden {
        Some(h) => h.to_string(),
        None if reply.kind.as_deref() == Some("digest") => plain.split('\n').next().unwrap_or("").to_string(),
        None => plain,
    };
    let buttons = reply.att.buttons.as_deref().unwrap_or(&[]);
    // A yes that moves money or reaches someone is never pressed from a lock screen: that one opens the app.
    let actions: Vec<Value> = buttons
        .iter()
        .filter(|b| js_len(&b.data) <= 64 && !js_re!(r"^(?:confirm|cancel):").test(&b.data))
        .take(2)
        .map(|b| json!({ "action": b.data, "title": js_slice(&b.label, 0, Some(40)) }))
        .collect();
    let view = view_for(reply);
    Value::Object(obj! {
        "title" => "lifeline",
        "body" => if js_len(&body) > 600 { format!("{}...", js_slice(&body, 0, Some(597))) } else { body },
        "private" => hidden.is_some(),
        "tag" => format!("ll-{}", to_base36(now_ms())),
        "url" => format!("/#{view}"),
        "actions" => Value::Array(actions),
        // Without actions on this platform, the notification opens the app where the buttons are.
        "buttons" => serde_json::to_value(buttons.iter().take(4).collect::<Vec<_>>()).unwrap_or_default(),
    })
}

/// Send one reply to every browser the person turned notifications on in. True when at least one took it.
pub async fn send_to_app(db: &Db, user_id: i64, reply: &Reply) -> Result<bool> {
    if !push_on() {
        return Ok(false);
    }
    let subs = db.query("SELECT id, endpoint, p256dh, auth FROM push_subscriptions WHERE user_id=$1", [P::from(user_id)]).await?;
    if subs.is_empty() {
        return Ok(false);
    }
    let client = CLIENT.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_else(real_client);
    let payload = js_stringify(&notification_for(reply));
    let urgent = js_re!(r"\b(?:rem|med):").test(&button_data(reply).join(" "));
    let c = config();
    let options = PushOptions {
        ttl: 12 * 3600,
        urgency: if urgent { "high" } else { "normal" },
        subject: c.vapid_subject.clone(),
        public_key: c.vapid_public_key.clone(),
        private_key: c.vapid_private_key.clone(),
    };
    let mut reached = 0;
    for s in &subs {
        let sub = PushSubscriptionJson { endpoint: s.string("endpoint"), keys: PushKeys { p256dh: s.string("p256dh"), auth: s.string("auth") } };
        let mut sent = client(sub, payload.clone(), options.clone()).await;
        if sent.is_ok() {
            reached += 1;
            // Like the TS try block: a database error after the send lands in the same catch.
            let after = async {
                db.query("UPDATE push_subscriptions SET last_ok_at=now() WHERE id=$1", [P::from(s.int("id"))]).await?;
                record_push(db, user_id, true, Some(201)).await
            };
            if let Err(e) = after.await {
                sent = Err(PushError { message: e.to_string(), ..Default::default() });
            }
        }
        match sent {
            Ok(()) => {}
            Err(e) => {
                let status = e.status_code.unwrap_or(0) as i64;
                record_push(db, user_id, false, (status != 0).then_some(status)).await?;
                // 404 and 410: the browser dropped it. 403 with a VAPID complaint: it was made with an older server key and can
                // never be reached again. Either way it goes, and the page makes a fresh one on its next visit (resumePush).
                let said = e.body.clone().unwrap_or_else(|| e.message.clone());
                if status == 404 || status == 410 || (status == 403 && js_re!(r"vapid|credential", "i").test(&said)) {
                    db.query("DELETE FROM push_subscriptions WHERE id=$1", [P::from(s.int("id"))]).await?;
                    info!(user = user_id, status, "push subscription gone, dropped");
                } else {
                    warn!(user = user_id, status, err = %js_slice(&e.message, 0, Some(120)), "push send failed");
                }
            }
        }
    }
    tidy_identity(db, Some(user_id)).await?;
    Ok(reached > 0)
}

/// The "app" sender for dispatch. The message also lands in the web chat, like the web inbox does.
pub fn register_app(db: Db) {
    register_sender(Channel::App, move |external_id, reply| {
        let db = db.clone();
        async move {
            let user_id = js_re!(r"^app:(\d+)$").exec(&external_id).map(|m| js_number(m.str(1))).unwrap_or(f64::NAN);
            if !(user_id.is_finite() && user_id != 0.0) {
                bail!("bad app identity");
            }
            let user_id = user_id as i64;
            if !send_to_app(&db, user_id, &reply).await? {
                bail!("no device took the notification");
            }
            db.query("INSERT INTO messages (user_id, role, content) VALUES ($1,'assistant',$2)", [P::from(user_id), P::from(&reply.text)]).await?;
            Ok(())
        }
    });
}

/// What the website needs to know, for /api/public. The public key is meant to be public.
pub fn push_public() -> Value {
    if push_on() {
        json!({ "on": true, "key": config().vapid_public_key })
    } else {
        json!({ "on": false, "key": null })
    }
}

// ---------------------------------------------------------------- web-push, by hand

/// web-push's `sendNotification`: VAPID headers, aes128gcm body, POST, non-2xx is an error with the status and body.
pub async fn send_notification(sub: &PushSubscriptionJson, payload: &str, options: &PushOptions) -> std::result::Result<(), PushError> {
    let fail = |m: &str| PushError { message: m.to_string(), ..Default::default() };
    let ua_public = b64_lenient(&sub.keys.p256dh);
    if ua_public.len() != 65 {
        return Err(fail("The subscription p256dh value should be 65 bytes long."));
    }
    let auth = b64_lenient(&sub.keys.auth);
    if auth.len() < 16 {
        return Err(fail("The subscription auth key should be at least 16 bytes long"));
    }
    let body = encrypt_aes128gcm(&ua_public, &auth, payload.as_bytes()).map_err(|e| fail(&e))?;
    let mut req = crate::base::http::client()
        .post(&sub.endpoint)
        .header("TTL", options.ttl.to_string())
        .header("Content-Length", body.len().to_string())
        .header("Content-Type", "application/octet-stream")
        .header("Content-Encoding", "aes128gcm")
        .header("Urgency", options.urgency);
    if !sub.endpoint.starts_with("https://android.googleapis.com/gcm/send") {
        let jwt = vapid_jwt(&sub.endpoint, &options.subject, &options.private_key).map_err(|e| fail(&e))?;
        req = req.header("Authorization", format!("vapid t={jwt}, k={}", options.public_key));
    }
    let r = req.body(body).send().await.map_err(|e| fail(&e.to_string()))?;
    let status = r.status().as_u16();
    let text = r.text().await.unwrap_or_default();
    if !(200..=299).contains(&status) {
        return Err(PushError { status_code: Some(status), body: Some(text), message: "Received unexpected response code".into() });
    }
    Ok(())
}

/// The VAPID JWT: `{"typ":"JWT","alg":"ES256"}` and `{aud, exp: now + 12h, sub}`, signed with the server's key.
fn vapid_jwt(endpoint: &str, subject: &str, private_key: &str) -> std::result::Result<String, String> {
    use p256::ecdsa::signature::Signer;
    let u = url::Url::parse(endpoint).map_err(|e| e.to_string())?;
    let host = match u.port() {
        Some(p) => format!("{}:{p}", u.host_str().unwrap_or("")),
        None => u.host_str().unwrap_or("").to_string(),
    };
    let aud = format!("{}://{host}", u.scheme());
    let exp = now_ms() / 1000 + 12 * 60 * 60;
    let header = b64url(br#"{"typ":"JWT","alg":"ES256"}"#);
    let claims = b64url(js_stringify(&json!({ "aud": aud, "exp": exp, "sub": subject })).as_bytes());
    let key = p256::ecdsa::SigningKey::from_slice(&b64_lenient(private_key)).map_err(|e| e.to_string())?;
    let input = format!("{header}.{claims}");
    let sig: p256::ecdsa::Signature = key.sign(input.as_bytes());
    Ok(format!("{input}.{}", b64url(&sig.to_bytes())))
}

fn hkdf(salt: &[u8], ikm: &[u8], info: &[u8], len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len];
    hkdf::Hkdf::<sha2::Sha256>::new(Some(salt), ikm).expand(info, &mut out).expect("hkdf length");
    out
}

/// RFC 8291 / RFC 8188 aes128gcm, as the `ece` package writes it: a fresh key pair and salt per message,
/// record size 4096, the sender's public key as the key id.
fn encrypt_aes128gcm(ua_public: &[u8], auth: &[u8], content: &[u8]) -> std::result::Result<Vec<u8>, String> {
    use aes_gcm::aead::{Aead, KeyInit};
    use p256::elliptic_curve::sec1::ToEncodedPoint;
    let ua = p256::PublicKey::from_sec1_bytes(ua_public).map_err(|e| e.to_string())?;
    let local = loop {
        if let Ok(k) = p256::SecretKey::from_slice(&random_bytes(32)) {
            break k;
        }
    };
    let as_public = local.public_key().to_encoded_point(false).as_bytes().to_vec();
    let shared = p256::ecdh::diffie_hellman(local.to_nonzero_scalar(), ua.as_affine());
    let salt = random_bytes(16);
    let info = [b"WebPush: info\0".as_slice(), ua_public, &as_public].concat();
    let ikm = hkdf(auth, shared.raw_secret_bytes(), &info, 32);
    let key = hkdf(&salt, &ikm, b"Content-Encoding: aes128gcm\0", 16);
    let base_nonce = hkdf(&salt, &ikm, b"Content-Encoding: nonce\0", 12);
    let cipher = aes_gcm::Aes128Gcm::new_from_slice(&key).map_err(|e| e.to_string())?;
    const RS: usize = 4096;
    let mut out = Vec::with_capacity(content.len() + 86 + 17);
    out.extend_from_slice(&salt);
    out.extend_from_slice(&(RS as u32).to_be_bytes());
    out.push(as_public.len() as u8);
    out.extend_from_slice(&as_public);
    let (mut start, mut counter) = (0usize, 0u64);
    loop {
        let end = start + RS - 17;
        let last = end >= content.len();
        let mut record = content[start.min(content.len())..end.min(content.len())].to_vec();
        record.push(if last { 2 } else { 1 });
        let mut nonce = base_nonce.clone();
        for (i, b) in counter.to_be_bytes()[2..].iter().enumerate() {
            nonce[6 + i] ^= b;
        }
        let nonce: [u8; 12] = nonce.as_slice().try_into().map_err(|_| "nonce".to_string())?;
        let sealed = cipher.encrypt(&aes_gcm::Nonce::from(nonce), record.as_slice()).map_err(|e| e.to_string())?;
        out.extend_from_slice(&sealed);
        if last {
            break;
        }
        start = end;
        counter += 1;
    }
    Ok(out)
}
