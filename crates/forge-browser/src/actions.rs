//! Browser actions built on raw CDP. Each action settles inside the service before returning,
//! so callers never sequence "click, wait, check" themselves.

use std::path::Path;
use std::time::{Duration, Instant};

use base64::Engine;
use forge_core::browser::{
    Assertion, BrowserError, BrowserInput, DevicePreset, ElementState, KeyMods, MouseButton,
    WaitTarget,
};
use forge_core::now_ms;
use serde_json::{Value, json};

use crate::cdp::{CdpLink, CdpSession};
use crate::redact::Redactor;
use crate::snapshot::{CompactSnapshot, SnapshotTarget, compact_ax_tree};

const RELEASE_WAIT: Duration = Duration::from_secs(1);

pub(crate) async fn send(
    cdp: &dyn CdpLink,
    session: &CdpSession,
    method: &'static str,
    params: Value,
) -> Result<Value, BrowserError> {
    cdp.send(Some(session.clone()), method, params)
        .await
        .map_err(|err| BrowserError::Backend(err.to_string()))
}

pub(crate) async fn send_browser(
    cdp: &dyn CdpLink,
    method: &'static str,
    params: Value,
) -> Result<Value, BrowserError> {
    cdp.send(None, method, params)
        .await
        .map_err(|err| BrowserError::Backend(err.to_string()))
}

pub(crate) async fn settle(quiet: Duration) {
    if !quiet.is_zero() {
        tokio::time::sleep(quiet).await;
    }
}

pub(crate) async fn navigate(
    cdp: &dyn CdpLink,
    session: &CdpSession,
    url: &str,
    quiet: Duration,
) -> Result<(), BrowserError> {
    send(cdp, session, "Page.navigate", json!({"url": url})).await?;
    settle(quiet).await;
    Ok(())
}

pub(crate) async fn back(
    cdp: &dyn CdpLink,
    session: &CdpSession,
    quiet: Duration,
) -> Result<String, BrowserError> {
    move_in_history(cdp, session, -1, quiet).await
}

pub(crate) async fn forward(
    cdp: &dyn CdpLink,
    session: &CdpSession,
    quiet: Duration,
) -> Result<String, BrowserError> {
    move_in_history(cdp, session, 1, quiet).await
}

pub(crate) async fn reload(
    cdp: &dyn CdpLink,
    session: &CdpSession,
    quiet: Duration,
) -> Result<String, BrowserError> {
    send(cdp, session, "Page.reload", json!({})).await?;
    settle(quiet).await;
    Ok("Reloaded".into())
}

async fn move_in_history(
    cdp: &dyn CdpLink,
    session: &CdpSession,
    delta: i64,
    quiet: Duration,
) -> Result<String, BrowserError> {
    let history = send(cdp, session, "Page.getNavigationHistory", json!({})).await?;
    let current = history
        .get("currentIndex")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let entries = history
        .get("entries")
        .and_then(Value::as_array)
        .ok_or_else(|| BrowserError::Backend("navigation history had no entries".into()))?;
    let wanted = current + delta;
    let Some(index) = usize::try_from(wanted)
        .ok()
        .filter(|index| *index < entries.len())
    else {
        return Ok(if delta < 0 {
            "Already at the first history entry".into()
        } else {
            "Already at the last history entry".into()
        });
    };
    let id = entries
        .get(index)
        .and_then(|entry| entry.get("id"))
        .and_then(Value::as_i64)
        .ok_or_else(|| BrowserError::Backend("navigation history entry had no id".into()))?;
    send(
        cdp,
        session,
        "Page.navigateToHistoryEntry",
        json!({"entryId": id}),
    )
    .await?;
    settle(quiet).await;
    Ok(if delta < 0 {
        "Went back".into()
    } else {
        "Went forward".into()
    })
}

pub(crate) async fn snapshot(
    cdp: &dyn CdpLink,
    session: &CdpSession,
    redactor: &Redactor,
) -> Result<CompactSnapshot, BrowserError> {
    let tree = send(cdp, session, "Accessibility.getFullAXTree", json!({})).await?;
    compact_ax_tree(&tree, redactor)
}

fn quad_center(quads: &Value) -> (f64, f64) {
    let Some(quad) = quads
        .get("quads")
        .and_then(Value::as_array)
        .and_then(|all| all.first())
        .and_then(Value::as_array)
    else {
        return (0.0, 0.0);
    };
    let xs = quad
        .iter()
        .step_by(2)
        .filter_map(Value::as_f64)
        .collect::<Vec<_>>();
    let ys = quad
        .iter()
        .skip(1)
        .step_by(2)
        .filter_map(Value::as_f64)
        .collect::<Vec<_>>();
    if xs.is_empty() || ys.is_empty() {
        return (0.0, 0.0);
    }
    (
        xs.iter().sum::<f64>() / xs.len() as f64,
        ys.iter().sum::<f64>() / ys.len() as f64,
    )
}

async fn mouse_event(
    cdp: &dyn CdpLink,
    session: &CdpSession,
    kind: &str,
    point: (f64, f64),
    button: Option<MouseButton>,
    clicks: u8,
    touch: bool,
) -> Result<(), BrowserError> {
    let button = button.map(mouse_button).unwrap_or("none");
    send(
        cdp,
        session,
        "Input.dispatchMouseEvent",
        json!({
            "type": kind,
            "x": point.0,
            "y": point.1,
            "button": button,
            "clickCount": clicks,
            "emulateTouchFromMouseEvent": touch,
        }),
    )
    .await?;
    Ok(())
}

pub(crate) type HeldAt = std::sync::Mutex<Option<(f64, f64)>>;

fn set_held(held: &HeldAt, point: Option<(f64, f64)>) -> Option<(f64, f64)> {
    let mut held = held
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    std::mem::replace(&mut *held, point)
}

pub(crate) async fn release_held(
    cdp: &dyn CdpLink,
    session: &CdpSession,
    held: &HeldAt,
    touch: bool,
) {
    let Some(point) = set_held(held, None) else {
        return;
    };
    let release = mouse_event(
        cdp,
        session,
        "mouseReleased",
        point,
        Some(MouseButton::Left),
        1,
        touch,
    );
    if !matches!(
        tokio::time::timeout(RELEASE_WAIT, release).await,
        Ok(Ok(()))
    ) {
        tracing::warn!("the mouse button of a stopped click could not be released");
    }
}

pub(crate) async fn click_target(
    cdp: &dyn CdpLink,
    session: &CdpSession,
    target: &SnapshotTarget,
    held: &HeldAt,
    touch: bool,
    quiet: Duration,
) -> Result<(), BrowserError> {
    let backend_node_id = target.backend_node_id.ok_or_else(|| {
        BrowserError::Refused("element reference has no clickable DOM node".into())
    })?;
    let _ = send(
        cdp,
        session,
        "DOM.scrollIntoViewIfNeeded",
        json!({"backendNodeId": backend_node_id}),
    )
    .await;
    let quads = send(
        cdp,
        session,
        "DOM.getContentQuads",
        json!({"backendNodeId": backend_node_id}),
    )
    .await?;
    let (x, y) = quad_center(&quads);
    mouse_event(cdp, session, "mouseMoved", (x, y), None, 0, touch).await?;
    set_held(held, Some((x, y)));
    mouse_event(
        cdp,
        session,
        "mousePressed",
        (x, y),
        Some(MouseButton::Left),
        1,
        touch,
    )
    .await?;
    mouse_event(
        cdp,
        session,
        "mouseReleased",
        (x, y),
        Some(MouseButton::Left),
        1,
        touch,
    )
    .await?;
    set_held(held, None);
    settle(quiet).await;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn type_target(
    cdp: &dyn CdpLink,
    session: &CdpSession,
    target: &SnapshotTarget,
    held: &HeldAt,
    text: &str,
    submit: bool,
    touch: bool,
    quiet: Duration,
) -> Result<(), BrowserError> {
    click_target(cdp, session, target, held, touch, Duration::ZERO).await?;
    send(cdp, session, "Input.insertText", json!({"text": text})).await?;
    if submit {
        press_key(cdp, session, "Enter", Duration::ZERO).await?;
    }
    settle(quiet).await;
    Ok(())
}

pub(crate) async fn press_key(
    cdp: &dyn CdpLink,
    session: &CdpSession,
    key: &str,
    quiet: Duration,
) -> Result<(), BrowserError> {
    let text = if key.chars().count() == 1 {
        Some(key.to_owned())
    } else {
        None
    };
    for kind in ["rawKeyDown", "keyUp"] {
        let mut params = json!({
            "type": kind,
            "key": key,
            "code": key,
            "modifiers": 0,
        });
        if kind == "rawKeyDown"
            && let Some(text) = &text
        {
            params["text"] = Value::String(text.clone());
        }
        send(cdp, session, "Input.dispatchKeyEvent", params).await?;
    }
    settle(quiet).await;
    Ok(())
}

pub(crate) async fn set_device(
    cdp: &dyn CdpLink,
    session: &CdpSession,
    preset: DevicePreset,
) -> Result<(), BrowserError> {
    let spec = preset.spec();
    if preset == DevicePreset::Desktop {
        send(
            cdp,
            session,
            "Emulation.clearDeviceMetricsOverride",
            json!({}),
        )
        .await?;
    } else {
        send(
            cdp,
            session,
            "Emulation.setDeviceMetricsOverride",
            json!({
                "width": spec.width,
                "height": spec.height,
                "deviceScaleFactor": spec.dpr,
                "mobile": spec.touch,
            }),
        )
        .await?;
    }
    // Chrome rejects maxTouchPoints outside 1..=16, so a non-touch device sends no count.
    let touch = if spec.touch {
        json!({"enabled": true, "maxTouchPoints": 5})
    } else {
        json!({"enabled": false})
    };
    send(cdp, session, "Emulation.setTouchEmulationEnabled", touch).await?;
    if spec.mobile_ua {
        send(
            cdp,
            session,
            "Emulation.setUserAgentOverride",
            json!({"userAgent": "Mozilla/5.0 (Linux; Android 14; ForgePhone) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/158.0.0.0 Mobile Safari/537.36"}),
        )
        .await?;
    }
    Ok(())
}

pub(crate) async fn screenshot(
    cdp: &dyn CdpLink,
    session: &CdpSession,
    project_root: &Path,
    full_page: bool,
) -> Result<(std::path::PathBuf, Vec<u8>), BrowserError> {
    let result = send(
        cdp,
        session,
        "Page.captureScreenshot",
        json!({"format":"png","captureBeyondViewport":full_page}),
    )
    .await?;
    let encoded = result
        .get("data")
        .and_then(Value::as_str)
        .ok_or_else(|| BrowserError::Backend("screenshot reply had no data".into()))?;
    let png = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|err| BrowserError::Backend(format!("screenshot base64: {err}")))?;

    let dir = project_root.join(".forge").join("browser").join("shots");
    std::fs::create_dir_all(&dir)
        .map_err(|err| BrowserError::Backend(format!("create screenshot folder: {err}")))?;
    let path = dir.join(format!("{}.png", now_ms()));
    std::fs::write(&path, &png)
        .map_err(|err| BrowserError::Backend(format!("write screenshot: {err}")))?;
    Ok((path, png))
}

fn mouse_button(button: MouseButton) -> &'static str {
    match button {
        MouseButton::Left => "left",
        MouseButton::Middle => "middle",
        MouseButton::Right => "right",
    }
}

fn modifier_mask(mods: KeyMods) -> u8 {
    u8::from(mods.alt)
        + u8::from(mods.ctrl) * 2
        + u8::from(mods.meta) * 4
        + u8::from(mods.shift) * 8
}

pub(crate) async fn forward_input(
    cdp: &dyn CdpLink,
    session: &CdpSession,
    input: BrowserInput,
    touch: bool,
) -> Result<(), BrowserError> {
    match input {
        BrowserInput::Move { x, y } => {
            mouse_event(
                cdp,
                session,
                "mouseMoved",
                (x as f64, y as f64),
                None,
                0,
                touch,
            )
            .await?;
        }
        BrowserInput::Down {
            x,
            y,
            button,
            clicks,
        } => {
            mouse_event(
                cdp,
                session,
                "mousePressed",
                (x as f64, y as f64),
                Some(button),
                clicks,
                touch,
            )
            .await?;
        }
        BrowserInput::Up { x, y, button } => {
            mouse_event(
                cdp,
                session,
                "mouseReleased",
                (x as f64, y as f64),
                Some(button),
                1,
                touch,
            )
            .await?;
        }
        BrowserInput::Wheel { x, y, dx, dy } => {
            send(
                cdp,
                session,
                "Input.dispatchMouseEvent",
                json!({
                    "type":"mouseWheel",
                    "x":x,
                    "y":y,
                    "deltaX":dx,
                    "deltaY":dy,
                    "emulateTouchFromMouseEvent":touch,
                }),
            )
            .await?;
        }
        BrowserInput::Key {
            down,
            key,
            code,
            mods,
            text,
        } => {
            let mut params = json!({
                "type": if down { "keyDown" } else { "keyUp" },
                "key": key,
                "code": code,
                "modifiers": modifier_mask(mods),
            });
            if down && let Some(text) = text {
                params["text"] = Value::String(text);
            }
            send(cdp, session, "Input.dispatchKeyEvent", params).await?;
        }
        BrowserInput::Text { text } => {
            send(cdp, session, "Input.insertText", json!({"text": text})).await?;
        }
    }
    Ok(())
}

/// Live page state used by assertions and waits.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PageState {
    pub(crate) url: String,
    pub(crate) title: String,
    pub(crate) text: String,
}

pub(crate) async fn evaluate_state(
    cdp: &dyn CdpLink,
    session: &CdpSession,
) -> Result<PageState, BrowserError> {
    let result = send(
        cdp,
        session,
        "Runtime.evaluate",
        json!({
            "expression":"JSON.stringify({url:location.href,title:document.title,text:document.body?document.body.innerText:''})",
            "returnByValue":true,
        }),
    )
    .await?;
    let encoded = result
        .get("result")
        .and_then(|value| value.get("value"))
        .and_then(Value::as_str)
        .unwrap_or("{}");
    let value = serde_json::from_str::<Value>(encoded).unwrap_or(Value::Null);
    Ok(PageState {
        url: value
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        title: value
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        text: value
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
    })
}

fn element_matches(target: Option<&SnapshotTarget>, state: ElementState) -> (bool, String) {
    let Some(target) = target else {
        return (false, "element is absent".into());
    };
    let passed = match state {
        ElementState::Exists => true,
        ElementState::Visible => target.visible,
        ElementState::Enabled => target.enabled,
        ElementState::Hidden => !target.visible,
    };
    (
        passed,
        format!("visible={} enabled={}", target.visible, target.enabled),
    )
}

pub(crate) fn evaluate_assertion(
    assertion: &Assertion,
    page: &PageState,
    target: Option<&SnapshotTarget>,
) -> (bool, String) {
    match assertion {
        Assertion::UrlContains(text) => (
            page.url.contains(text.as_str()),
            format!("url is {}", page.url),
        ),
        Assertion::TitleContains(text) => (
            page.title.contains(text.as_str()),
            format!("title is {}", page.title),
        ),
        Assertion::TextVisible(text) => (
            page.text.contains(text.as_str()),
            format!("page text length is {}", page.text.len()),
        ),
        Assertion::Element { state, .. } => element_matches(target, *state),
    }
}

fn wait_matches(wait: &WaitTarget, page: &PageState, target: Option<&SnapshotTarget>) -> bool {
    match wait {
        WaitTarget::UrlContains(text) => page.url.contains(text.as_str()),
        WaitTarget::TitleContains(text) => page.title.contains(text.as_str()),
        WaitTarget::TextVisible(text) => page.text.contains(text.as_str()),
        WaitTarget::Element { state, .. } => element_matches(target, *state).0,
        WaitTarget::Settled => true,
    }
}

pub(crate) async fn wait_for(
    cdp: &dyn CdpLink,
    session: &CdpSession,
    wait: &WaitTarget,
    timeout_s: u8,
    target: Option<&SnapshotTarget>,
    quiet: Duration,
) -> Result<String, BrowserError> {
    settle(quiet).await;
    let deadline = Instant::now()
        + Duration::from_secs(u64::from(
            timeout_s.min(forge_core::browser::WAIT_FOR_MAX_S),
        ));
    loop {
        let page = evaluate_state(cdp, session).await?;
        if wait_matches(wait, &page, target) {
            return Ok("condition met".into());
        }
        if Instant::now() >= deadline {
            return Err(BrowserError::Backend("wait condition timed out".into()));
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
