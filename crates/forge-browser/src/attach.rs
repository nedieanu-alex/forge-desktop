use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::cdp::{CdpError, CdpLink, CdpSession, WsCdpLink};

pub const WEBVIEW2_USER_DATA: &str = "EBWebView";

pub fn webview_user_data_dir(profile: &Path) -> PathBuf {
    profile.join(WEBVIEW2_USER_DATA)
}

pub fn parse_devtools_active_port(text: &str) -> Option<(u16, String)> {
    let mut lines = text.lines();
    let port = lines.next()?.trim().parse::<u16>().ok()?;
    let path = lines.next()?.trim();
    (port != 0 && path.starts_with('/')).then(|| (port, path.to_owned()))
}

pub fn read_devtools_active_port(user_data_dir: &Path) -> Option<(u16, String)> {
    let text = std::fs::read_to_string(user_data_dir.join("DevToolsActivePort")).ok()?;
    parse_devtools_active_port(&text)
}

pub fn devtools_ws_url(port: u16, path: &str) -> String {
    format!("ws://127.0.0.1:{port}{path}")
}

pub async fn attach_user_data_dir(
    user_data_dir: &Path,
    timeout: Duration,
) -> Result<WsCdpLink, CdpError> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some((port, path)) = read_devtools_active_port(user_data_dir) {
            return WsCdpLink::connect(devtools_ws_url(port, &path)).await;
        }
        if Instant::now() >= deadline {
            return Err(CdpError::Transport(format!(
                "no DevToolsActivePort in {} after {} s",
                user_data_dir.display(),
                timeout.as_secs()
            )));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

pub async fn attach_first_page(link: &dyn CdpLink) -> Result<CdpSession, CdpError> {
    let targets = link.send(None, "Target.getTargets", json!({})).await?;
    let target = targets
        .get("targetInfos")
        .and_then(Value::as_array)
        .and_then(|infos| {
            infos
                .iter()
                .find(|info| info.get("type").and_then(Value::as_str) == Some("page"))
        })
        .and_then(|info| info.get("targetId").and_then(Value::as_str))
        .ok_or_else(|| CdpError::Chrome("no page target".into()))?
        .to_owned();
    let attached = link
        .send(
            None,
            "Target.attachToTarget",
            json!({ "targetId": target, "flatten": true }),
        )
        .await?;
    attached
        .get("sessionId")
        .and_then(Value::as_str)
        .map(|id| CdpSession(id.to_owned()))
        .ok_or_else(|| CdpError::Chrome("attachToTarget returned no sessionId".into()))
}

pub async fn evaluate(
    link: &dyn CdpLink,
    session: &CdpSession,
    expression: &str,
) -> Result<Value, CdpError> {
    let reply = link
        .send(
            Some(session.clone()),
            "Runtime.evaluate",
            json!({ "expression": expression, "returnByValue": true }),
        )
        .await?;
    if let Some(details) = reply.get("exceptionDetails") {
        return Err(CdpError::Chrome(format!("evaluate threw: {details}")));
    }
    Ok(reply
        .get("result")
        .and_then(|result| result.get("value"))
        .cloned()
        .unwrap_or(Value::Null))
}

pub async fn navigate_and_evaluate(
    link: &dyn CdpLink,
    url: &str,
    expression: &str,
) -> Result<(CdpSession, Value), CdpError> {
    let session = attach_first_page(link).await?;
    link.send(
        Some(session.clone()),
        "Page.navigate",
        json!({ "url": url }),
    )
    .await?;
    let value = evaluate(link, &session, expression).await?;
    Ok((session, value))
}
