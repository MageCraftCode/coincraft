//! Telegram Bot API transport. The bot token sits in the request URL, so a `reqwest::Error`
//! (its Display and Debug print the URL) is never formatted, logged or returned: every failure
//! is mapped to a fixed code.
use super::{Outgoing, SendError};
use crate::AppState;
use serde_json::{Value, json};
use std::time::Duration;

const MAX_BODY: usize = 1 << 20;

pub struct Detected {
    pub chat_id: String,
    pub first_name: String,
}

fn client() -> Result<reqwest::Client, SendError> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .build()
        .map_err(|_| SendError::Transient("telegram_unavailable"))
}

fn url(st: &AppState, token: &[u8], method: &str) -> Result<String, SendError> {
    let t =
        std::str::from_utf8(token).map_err(|_| SendError::Rejected("telegram_token_rejected"))?;
    Ok(format!("{}/bot{t}/{method}", st.telegram_api))
}

fn by_status(s: u16) -> Result<(), SendError> {
    match s {
        200..=299 => Ok(()),
        401 | 403 => Err(SendError::Rejected("telegram_token_rejected")),
        // 404: Telegram's answer to a malformed token path.
        404 => Err(SendError::Rejected("telegram_token_rejected")),
        400 => Err(SendError::Permanent("telegram_chat_invalid")),
        // getUpdates conflicts with a configured webhook.
        409 => Err(SendError::Permanent("telegram_webhook_set")),
        _ => Err(SendError::Transient("telegram_unavailable")),
    }
}

pub async fn send(
    st: &AppState,
    token: &[u8],
    chat_id: &str,
    out: &Outgoing,
) -> Result<(), SendError> {
    let text = match &out.url {
        Some(u) => format!("{}\n{u}", out.text),
        None => out.text.clone(),
    };
    let body = json!({"chat_id": chat_id, "text": text, "disable_web_page_preview": true});
    let res = client()?
        .post(url(st, token, "sendMessage")?)
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .map_err(|_| SendError::Transient("telegram_unavailable"))?;
    by_status(res.status().as_u16())
}

/// The newest private chat that wrote to the bot, if any.
pub async fn detect(st: &AppState, token: &[u8]) -> Result<Option<Detected>, SendError> {
    let unavailable = SendError::Transient("telegram_unavailable");
    let mut res = client()?
        .get(url(st, token, "getUpdates")?)
        .send()
        .await
        .map_err(|_| unavailable)?;
    by_status(res.status().as_u16())?;
    let mut buf = Vec::new();
    while let Some(c) = res
        .chunk()
        .await
        .map_err(|_| SendError::Transient("telegram_unavailable"))?
    {
        buf.extend_from_slice(&c);
        if buf.len() > MAX_BODY {
            return Err(SendError::Transient("telegram_unavailable"));
        }
    }
    let v: Value =
        serde_json::from_slice(&buf).map_err(|_| SendError::Transient("telegram_unavailable"))?;
    let found = v["result"]
        .as_array()
        .into_iter()
        .flatten()
        .rev()
        .find_map(|u| {
            let chat = &u["message"]["chat"];
            (chat["type"] == "private").then(|| Detected {
                chat_id: chat["id"]
                    .as_i64()
                    .map(|i| i.to_string())
                    .unwrap_or_default(),
                first_name: chat["first_name"].as_str().unwrap_or_default().to_owned(),
            })
        });
    Ok(found.filter(|d| !d.chat_id.is_empty()))
}
