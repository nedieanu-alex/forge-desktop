use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError, Weak};
use std::time::{Duration, Instant};

use forge_core::ProjectId;
use forge_core::ipc_health::{CheckResult, HealthReply, UpdateStatus};
use forge_core::ipc_m8::CallRefusal;
use forge_core::release::{self, BODY_MAX_BYTES};
use forge_core::settings::UPDATES_AUTO_CHECK;
use forge_core::surface::health::clock;
use forge_core::{UnixMs, now_ms};
use serde::{Deserialize, Serialize};

use crate::hub::blocking;
use crate::server::Shared;

pub(crate) const CHECK_EVERY: Duration = Duration::from_secs(60 * 60);
const DAILY_MS: UnixMs = 24 * 60 * 60 * 1_000;
const SPACING: Duration = Duration::from_secs(60);
const TIMEOUT: Duration = Duration::from_secs(10);
const PRODUCTION_BASE: &str = "https://api.github.com";
const KV_LAST: &str = "updates.last";
const KV_TRIED: &str = "updates.tried";
const KV_LIMITED: &str = "updates.limited_until";
const OFFLINE: &str = "could not reach github.com; Forge keeps working";
const LIMIT_FALLBACK_MS: UnixMs = 60 * 60 * 1_000;

#[derive(Debug, Default)]
pub(crate) struct UpdateSlot {
    in_flight: AtomicBool,
    last_request: Mutex<Option<Instant>>,
    failure: Mutex<Option<String>>,
}

struct Flight<'a>(&'a AtomicBool);

impl Drop for Flight<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Stored {
    at_ms: UnixMs,
    result: CheckResult,
}

enum Fetched {
    Body(Vec<u8>),
    NotFound,
    Limited { reset_ms: Option<UnixMs> },
    Failed(String),
}

fn unavailable(reason: impl Into<String>) -> Box<HealthReply> {
    Box::new(HealthReply::Unavailable {
        reason: reason.into(),
    })
}

fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

fn short_dir(home: &crate::doctor::Home, dir: &std::path::Path) -> std::path::PathBuf {
    std::path::PathBuf::from(home.short(&dir.display().to_string()))
}

pub(crate) async fn switch_on(shared: &Shared) -> bool {
    matches!(
        crate::settings_wire::value(shared, ProjectId(0), UPDATES_AUTO_CHECK).await,
        Ok(Some(serde_json::Value::Bool(true)))
    )
}

async fn kv_read(shared: &Shared, key: &'static str) -> Result<Option<String>, Box<HealthReply>> {
    blocking(&shared.store, move |store| store.kv_get(key))
        .await
        .map_err(|err| unavailable(format!("the update state could not be read: {err}")))
}

async fn kv_write(shared: &Shared, key: &'static str, value: String) {
    if let Err(err) = blocking(&shared.store, move |store| store.kv_set(key, &value)).await {
        tracing::warn!(%err, key, "the update state could not be kept");
    }
}

async fn stored(shared: &Shared) -> Result<Option<Stored>, Box<HealthReply>> {
    Ok(kv_read(shared, KV_LAST)
        .await?
        .and_then(|text| serde_json::from_str(&text).ok()))
}

async fn limited_until(shared: &Shared) -> Option<UnixMs> {
    let until = kv_read(shared, KV_LIMITED)
        .await
        .ok()??
        .parse::<UnixMs>()
        .ok()?;
    (until > now_ms()).then_some(until)
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) async fn status(shared: &Shared) -> Result<UpdateStatus, Box<HealthReply>> {
    let stored = stored(shared).await?;
    let failure = lock(&shared.updates.failure).clone();
    let result = if let Some(until_ms) = limited_until(shared).await {
        CheckResult::Limited { until_ms }
    } else if let Some(why) = failure {
        CheckResult::Failed { why }
    } else {
        stored
            .as_ref()
            .map_or(CheckResult::Never, |stored| stored.result.clone())
    };
    Ok(UpdateStatus {
        switch_on: switch_on(shared).await,
        current: current_version().to_owned(),
        install_dir: short_dir(
            &crate::doctor::Home::current(),
            &forge_paths::resolve::exe_dir().unwrap_or_default(),
        ),
        last_check_ms: stored.map(|stored| stored.at_ms),
        result,
        checking: shared.updates.in_flight.load(Ordering::SeqCst),
    })
}

pub(crate) async fn check_now(shared: &Shared) -> Result<UpdateStatus, Box<HealthReply>> {
    if shared.updates.in_flight.load(Ordering::SeqCst) {
        return Err(busy("a check is already running"));
    }
    if limited_until(shared).await.is_none() {
        let recent = lock(&shared.updates.last_request).is_some_and(|at| at.elapsed() < SPACING);
        if recent {
            return Err(busy("checked less than a minute ago"));
        }
    }
    let result = run_check(shared).await?;
    match result {
        CheckResult::Never | CheckResult::UpToDate { .. } | CheckResult::Available { .. } => {
            status(shared).await
        }
        CheckResult::NoPublicRelease => Err(unavailable(format!(
            "no public release found for {}",
            release::RELEASES_REPO
        ))),
        CheckResult::Limited { until_ms } => Err(unavailable(format!(
            "GitHub is limiting checks until {}",
            clock(until_ms)
        ))),
        CheckResult::Failed { why } => Err(unavailable(why)),
    }
}

fn busy(what: &str) -> Box<HealthReply> {
    Box::new(HealthReply::Refused(CallRefusal::Busy {
        what: what.to_owned(),
    }))
}

async fn run_check(shared: &Shared) -> Result<CheckResult, Box<HealthReply>> {
    if let Some(until_ms) = limited_until(shared).await {
        return Ok(CheckResult::Limited { until_ms });
    }
    if shared.updates.in_flight.swap(true, Ordering::SeqCst) {
        return Err(busy("a check is already running"));
    }
    let _flight = Flight(&shared.updates.in_flight);
    *lock(&shared.updates.last_request) = Some(Instant::now());
    kv_write(shared, KV_TRIED, now_ms().to_string()).await;
    let (base, test, timeout) = match &shared.update_test {
        Some(test) => (test.api_base.clone(), true, test.timeout.unwrap_or(TIMEOUT)),
        None => (PRODUCTION_BASE.to_owned(), false, TIMEOUT),
    };
    let result = match fetch(&base, test, timeout).await {
        Fetched::Body(body) => decide(&body),
        Fetched::NotFound => CheckResult::NoPublicRelease,
        Fetched::Limited { reset_ms } => CheckResult::Limited {
            until_ms: reset_ms.unwrap_or_else(|| now_ms() + LIMIT_FALLBACK_MS),
        },
        Fetched::Failed(why) => CheckResult::Failed { why },
    };
    record(shared, &result).await;
    Ok(result)
}

fn decide(body: &[u8]) -> CheckResult {
    let Some(current) = release::parse_tag(current_version()) else {
        return CheckResult::Failed {
            why: "this build has no readable version".to_owned(),
        };
    };
    match release::parse_latest(body) {
        Ok(latest) => release::compare(&current, &latest),
        Err(err) => CheckResult::Failed {
            why: format!("the release answer could not be read: {err}"),
        },
    }
}

async fn record(shared: &Shared, result: &CheckResult) {
    match result {
        CheckResult::UpToDate { .. }
        | CheckResult::Available { .. }
        | CheckResult::NoPublicRelease => {
            *lock(&shared.updates.failure) = None;
            let stored = Stored {
                at_ms: now_ms(),
                result: result.clone(),
            };
            if let Ok(text) = serde_json::to_string(&stored) {
                kv_write(shared, KV_LAST, text).await;
            }
            kv_write(shared, KV_LIMITED, "0".to_owned()).await;
        }
        CheckResult::Limited { until_ms } => {
            kv_write(shared, KV_LIMITED, until_ms.to_string()).await;
        }
        CheckResult::Failed { why } => {
            *lock(&shared.updates.failure) = Some(why.clone());
        }
        CheckResult::Never => {}
    }
}

async fn fetch(base: &str, test: bool, timeout: Duration) -> Fetched {
    let mut builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(timeout)
        .https_only(!test);
    if test {
        builder = builder.no_proxy();
    }
    let Ok(client) = builder.build() else {
        return Fetched::Failed(OFFLINE.to_owned());
    };
    let url = format!("{base}{}", release::LATEST_PATH);
    let sent = client
        .get(url)
        .header(reqwest::header::USER_AGENT, release::USER_AGENT)
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .header("X-GitHub-Api-Version", release::API_VERSION)
        .send()
        .await;
    let Ok(response) = sent else {
        return Fetched::Failed(OFFLINE.to_owned());
    };
    let status = response.status();
    if status.is_success() {
        return match read_capped(response).await {
            Some(body) => Fetched::Body(body),
            None => Fetched::Failed("the release answer was too large or cut off".to_owned()),
        };
    }
    if status == reqwest::StatusCode::NOT_FOUND {
        return Fetched::NotFound;
    }
    let header = |name: &str| {
        response
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
    };
    if matches!(status.as_u16(), 403 | 429)
        && header("x-ratelimit-remaining").as_deref() == Some("0")
    {
        let reset_ms = header("x-ratelimit-reset")
            .and_then(|text| text.trim().parse::<UnixMs>().ok())
            .and_then(|secs| secs.checked_mul(1_000))
            .filter(|ms| *ms > now_ms());
        return Fetched::Limited { reset_ms };
    }
    if status.is_redirection() {
        return Fetched::Failed("GitHub sent a redirect; Forge does not follow redirects".into());
    }
    Fetched::Failed(format!(
        "GitHub answered {}; Forge keeps working",
        status.as_u16()
    ))
}

async fn read_capped(mut response: reqwest::Response) -> Option<Vec<u8>> {
    if response
        .content_length()
        .is_some_and(|len| len > BODY_MAX_BYTES as u64)
    {
        return None;
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if body.len() + chunk.len() > BODY_MAX_BYTES {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    Some(body)
}

async fn due(shared: &Shared) -> bool {
    if limited_until(shared).await.is_some() {
        return false;
    }
    let at = |value: Option<String>| value.and_then(|text| text.parse::<UnixMs>().ok());
    let tried = at(kv_read(shared, KV_TRIED).await.ok().flatten());
    let last = stored(shared).await.ok().flatten().map(|s| s.at_ms);
    let newest = tried.into_iter().chain(last).max();
    newest.is_none_or(|at| now_ms().saturating_sub(at) >= DAILY_MS)
}

pub(crate) fn spawn_checker(shared: Weak<Shared>, every: Duration) {
    tokio::spawn(async move {
        loop {
            let Some(live) = shared.upgrade() else {
                return;
            };
            crate::crash_view::sync_keep(&live).await;
            if switch_on(&live).await && due(&live).await {
                let _ = run_check(&live).await;
            }
            drop(live);
            tokio::time::sleep(every).await;
        }
    });
}
