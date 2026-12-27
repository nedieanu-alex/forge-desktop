use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use forge_core::agent::TurnId;
use forge_core::engine::{EngineEvent, ToolSummary};
use forge_core::ipc::{IpcError, Reply};
use forge_core::ipc_pc::{
    PcAct, PcAppRow, PcCall, PcLease, PcReply, PcRow, PcSeen, PcStatus, PcVerb, PcView,
};
use forge_core::settings::PC_CONTROL;
use forge_core::surface::approval::card_lines;
use forge_core::surface::error::refusal;
use forge_core::surface::fence::untrusted_begin;
use forge_core::surface::pc::{
    APP_SOURCE, HUB_CHANGED, HUB_STEP, MAX_MINUTES, MAX_STEPS, PC_ACT, PC_APPS, PC_READ, PC_USE,
    PERSON_PAGE, goal_lines, used_app,
};
use forge_core::surface::{SurfaceError, SurfaceErrorCode};
use forge_core::{NewEvent, ProjectId, SessionId, Topic, now_ms};
use forge_pc::{
    MAX_ROWS, PcApp, PcAppId, PcControl, PcDriver, PcError, PcLook, PcPlace, PcRef, PcStep,
    app_refusal, is_secret, language_refusal, step_refusal,
};
use serde_json::{Value, json};

use crate::grants_wire::{Seat, seat};
use crate::server::Shared;
use crate::surface_wire::{agent_needs_approval, current_device, current_workflow};

const MINUTE: Duration = Duration::from_secs(60);
const TICKS_A_MINUTE: u32 = 60;
const PERSON_WORKS: &str = "the user is working in the app";
const ANSWER_ENDED: &str = "the answer it was approved for ended";
const SWITCHED_OFF: &str = "the user turned PC control off";
const HIDDEN: &str = "not kept: it comes from another program on this PC";

#[derive(Debug, Clone)]
pub struct PcSetup {
    pub driver: Arc<dyn PcDriver>,
    pub minute: Duration,
}

struct Lease {
    id: u64,
    owner: SessionId,
    turn: TurnId,
    app: PcAppId,
    ends: Instant,
    view: PcLease,
}

#[derive(Clone)]
struct Held {
    id: u64,
    turn: TurnId,
    app: PcAppId,
    ends: Instant,
    view: PcLease,
}

impl Lease {
    fn held(&self) -> Held {
        Held {
            id: self.id,
            turn: self.turn,
            app: self.app.clone(),
            ends: self.ends,
            view: self.view.clone(),
        }
    }
}

struct Stopped {
    err: SurfaceError,
    may_have_run: bool,
}

impl From<SurfaceError> for Stopped {
    fn from(err: SurfaceError) -> Self {
        Stopped {
            err,
            may_have_run: false,
        }
    }
}

#[derive(Clone, Copy)]
enum Ran {
    Yes,
    No,
    Unknown,
}

impl Ran {
    fn word(self) -> &'static str {
        match self {
            Ran::Yes => "yes",
            Ran::No => "no",
            Ran::Unknown => "unknown",
        }
    }
}

pub(crate) struct PcSlot {
    driver: Arc<dyn PcDriver>,
    minute: Duration,
    supported: bool,
    own: Option<PathBuf>,
    lease: Mutex<Option<Lease>>,
    one_call: tokio::sync::Mutex<()>,
    next: AtomicU64,
}

impl PcSlot {
    pub(crate) fn new(setup: Option<PcSetup>) -> Self {
        let supported = setup.is_some() || forge_pc::supported();
        let setup = setup.unwrap_or_else(|| PcSetup {
            driver: forge_pc::system_driver(),
            minute: MINUTE,
        });
        PcSlot {
            driver: setup.driver,
            minute: setup.minute,
            supported,
            own: std::env::current_exe().ok(),
            lease: Mutex::default(),
            one_call: tokio::sync::Mutex::default(),
            next: AtomicU64::new(1),
        }
    }

    fn lease(&self) -> MutexGuard<'_, Option<Lease>> {
        self.lease.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn view(&self) -> Option<PcLease> {
        self.lease().as_ref().map(|lease| lease.view.clone())
    }

    fn holds(&self, id: u64) -> bool {
        self.lease().as_ref().is_some_and(|lease| lease.id == id)
    }

    async fn ask<T: Send + 'static>(
        &self,
        work: impl FnOnce(&dyn PcDriver) -> Result<T, PcError> + Send + 'static,
    ) -> Result<T, PcError> {
        let driver = Arc::clone(&self.driver);
        tokio::task::spawn_blocking(move || work(driver.as_ref()))
            .await
            .unwrap_or_else(|err| {
                Err(PcError::Unavailable {
                    why: format!("the reader stopped ({err})"),
                })
            })
    }
}

fn no(code: SurfaceErrorCode, message: &str, next: &str) -> SurfaceError {
    refusal(code, message.to_owned(), Some(next.to_owned()))
}

fn off() -> SurfaceError {
    no(
        SurfaceErrorCode::Unavailable,
        "PC control is off",
        &format!("the user turns it on in {PERSON_PAGE}; do the work another way until then"),
    )
}

fn no_lease() -> SurfaceError {
    no(
        SurfaceErrorCode::NotAllowed,
        "you have no app to use now",
        &format!("forge_read(\"{PC_APPS}\"), then forge_do(\"{PC_USE}\", {{\"app\", \"goal\"}})"),
    )
}

fn ended(why: &str) -> SurfaceError {
    no(
        SurfaceErrorCode::NotAllowed,
        &format!("the use of the app ended: {why}"),
        "tell the user what is done and what is left; ask again only when they want you to go on",
    )
}

fn failed(err: &PcError) -> SurfaceError {
    let (code, next) = match err {
        PcError::Unavailable { .. } => (
            SurfaceErrorCode::Unavailable,
            "tell the user; do the work another way".to_owned(),
        ),
        PcError::Gone => (
            SurfaceErrorCode::NotFound,
            format!("ask the user to open it again, then forge_read(\"{PC_APPS}\")"),
        ),
        PcError::Hung => (
            SurfaceErrorCode::Unavailable,
            format!(
                "wait a little, then forge_read(\"{PC_READ}\"); tell the user when it stays stuck"
            ),
        ),
        PcError::MayHaveRun => (
            SurfaceErrorCode::Unavailable,
            format!(
                "forge_read(\"{PC_READ}\") to see whether it ran; do not send the step again before you know"
            ),
        ),
        PcError::Stale(_) => (
            SurfaceErrorCode::Stale,
            format!("forge_read(\"{PC_READ}\") for new refs"),
        ),
        PcError::NotPossible => (
            SurfaceErrorCode::BadInput,
            format!("forge_read(\"{PC_READ}\") shows what each control takes"),
        ),
        PcError::Failed(_) => (
            SurfaceErrorCode::Internal,
            format!("forge_read(\"{PC_READ}\") to see where the app stands"),
        ),
    };
    refusal(code, err.to_string(), Some(next))
}

async fn switched_on(shared: &Shared) -> bool {
    crate::settings_wire::value(shared, ProjectId(0), PC_CONTROL)
        .await
        .ok()
        .flatten()
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
}

async fn ready(shared: &Shared) -> Result<(), SurfaceError> {
    if !switched_on(shared).await {
        return Err(off());
    }
    if !shared.pc.supported {
        return Err(no(
            SurfaceErrorCode::Unavailable,
            "PC control works on Windows, macOS and Linux only",
            "do the work another way",
        ));
    }
    Ok(())
}

async fn may_use(shared: &Shared, actor: Option<SessionId>) -> Result<SessionId, SurfaceError> {
    let only = "only a chat the user started, in a Build turn, works in another app";
    let Some(me) = actor.filter(|_| current_workflow().is_none() && current_device().is_none())
    else {
        return Err(no(
            SurfaceErrorCode::NotAllowed,
            only,
            "ask an agent in a chat to do it",
        ));
    };
    if seat(shared, me).await.ok() != Some(Seat::Lead { by_person: true }) {
        return Err(no(
            SurfaceErrorCode::NotAllowed,
            only,
            "report what is needed; the user's own chat can do it",
        ));
    }
    if !shared.caps.builds(me) {
        return Err(no(
            SurfaceErrorCode::NotAllowed,
            only,
            "ask the user to switch the chat to Build",
        ));
    }
    Ok(me)
}

async fn lease_fault(shared: &Shared, held: &Held) -> Option<&'static str> {
    if !switched_on(shared).await {
        return Some(SWITCHED_OFF);
    }
    if Instant::now() >= held.ends {
        return Some("the time ran out");
    }
    if shared.turns.session_turn(held.view.session).await != Some(held.turn) {
        return Some(ANSWER_ENDED);
    }
    if !shared.approvals.watched_here() {
        return Some("the Forge window closed");
    }
    let (asked, own) = (held.app.clone(), shared.pc.own.clone());
    let facts = shared
        .pc
        .ask(move |driver| {
            let app = driver.app(&asked)?;
            Ok((
                app_refusal(&app, own.as_deref()).is_some(),
                driver.person_is_in(&asked)?,
            ))
        })
        .await;
    match facts {
        Ok((true, _)) => Some("the app is no longer one Forge may use"),
        Ok((_, true)) => Some(PERSON_WORKS),
        Ok((false, false)) => None,
        Err(PcError::Gone) => Some("the app closed"),
        Err(_) => Some("Forge could not check the app"),
    }
}

async fn standing(shared: &Shared, actor: Option<SessionId>) -> Result<Held, SurfaceError> {
    ready(shared).await?;
    let me = may_use(shared, actor).await?;
    let held = shared
        .pc
        .lease()
        .as_ref()
        .filter(|lease| lease.owner == me)
        .map(Lease::held)
        .ok_or_else(no_lease)?;
    if let Some(why) = lease_fault(shared, &held).await {
        end(shared, held.id, why).await;
        return Err(ended(why));
    }
    if !shared.pc.holds(held.id) {
        return Err(ended("the user stopped it"));
    }
    Ok(held)
}

async fn publish(shared: &Shared, session: SessionId, kind: &str, payload: Value) {
    let event = NewEvent {
        topic: Topic::session(session),
        kind: kind.to_owned(),
        payload,
    };
    if let Err(err) = shared.hub.publish(event).await {
        tracing::warn!(%err, "a PC control event could not be published");
    }
}

async fn end(shared: &Shared, id: u64, why: &str) -> Option<PcLease> {
    let lease = {
        let mut slot = shared.pc.lease();
        if slot.as_ref().is_none_or(|lease| lease.id != id) {
            return None;
        }
        slot.take()?
    };
    shared.pc.driver.rest();
    let payload = json!({ "app": used_app(&lease.view.app), "state": "ended", "why": why });
    publish(shared, lease.owner, HUB_CHANGED, payload).await;
    Some(lease.view)
}

fn watch(shared: &Shared, id: u64) {
    let Some(shared) = shared.arc() else {
        return;
    };
    let weak = Arc::downgrade(&shared);
    let tick = shared.pc.minute / TICKS_A_MINUTE;
    let mut endings = shared.turns.turn_endings();
    drop(shared);
    tokio::spawn(async move {
        loop {
            let _ = tokio::time::timeout(tick, endings.changed()).await;
            let Some(shared) = weak.upgrade() else {
                return;
            };
            let found = shared
                .pc
                .lease()
                .as_ref()
                .filter(|lease| lease.id == id)
                .map(Lease::held);
            let Some(held) = found else {
                return;
            };
            if let Some(why) = lease_fault(&shared, &held).await {
                end(&shared, id, why).await;
                return;
            }
        }
    });
}

pub(crate) async fn end_session(shared: &Shared, session: SessionId) {
    let found = shared
        .pc
        .lease()
        .as_ref()
        .filter(|lease| lease.owner == session)
        .map(|lease| lease.id);
    if let Some(id) = found {
        end(shared, id, "the chat was deleted").await;
    }
}

pub(crate) async fn handle(
    shared: &Shared,
    actor: Option<SessionId>,
    call: PcCall,
) -> Result<Reply, IpcError> {
    let done = match call {
        PcCall::Status => status(shared, actor).await,
        PcCall::Apps => apps(shared, actor).await,
        PcCall::Read { find } => read(shared, actor, find).await,
        PcCall::Use {
            goal,
            minutes,
            seen,
            ..
        } => grant(shared, actor, goal, minutes, seen).await,
        PcCall::Act { steps } => act(shared, actor, steps).await,
        PcCall::Release => release(shared, actor).await,
    };
    Ok(Reply::Pc {
        reply: done.unwrap_or_else(PcReply::Refused),
    })
}

fn is_the_person(actor: Option<SessionId>) -> bool {
    actor.is_none() && current_workflow().is_none() && current_device().is_none()
}

async fn status(shared: &Shared, actor: Option<SessionId>) -> Result<PcReply, SurfaceError> {
    if !is_the_person(actor) {
        return Err(no(
            SurfaceErrorCode::NotAllowed,
            "only the Forge window reads this",
            &format!("forge_read(\"{PC_APPS}\")"),
        ));
    }
    Ok(PcReply::Status(PcStatus {
        on: switched_on(shared).await,
        supported: shared.pc.supported,
        lease: shared.pc.view(),
    }))
}

async fn offered(shared: &Shared) -> Result<(Vec<PcApp>, Vec<PcApp>), SurfaceError> {
    let apps = shared
        .pc
        .ask(|driver| driver.apps())
        .await
        .map_err(|err| failed(&err))?;
    let own = shared.pc.own.as_deref();
    Ok(apps
        .into_iter()
        .partition(|app| app_refusal(app, own).is_none()))
}

async fn apps(shared: &Shared, actor: Option<SessionId>) -> Result<PcReply, SurfaceError> {
    ready(shared).await?;
    let caller = if is_the_person(actor) {
        None
    } else {
        Some(may_use(shared, actor).await?)
    };
    let (fine, never) = offered(shared).await?;
    let mut lease = shared.pc.view();
    if let Some(lease) = &mut lease
        && caller.is_some_and(|me| me != lease.session)
    {
        lease.goal = String::new();
        lease.exe = String::new();
    }
    Ok(PcReply::Apps {
        rows: fine
            .into_iter()
            .map(|app| PcAppRow {
                name: app.name,
                pid: app.id.pid,
                windows: app.windows,
            })
            .collect(),
        hidden: never.len(),
        lease,
    })
}

fn verbs(control: &PcControl, language: Option<&str>) -> Vec<PcVerb> {
    if language_refusal(language).is_some() {
        return Vec::new();
    }
    let look = PcLook {
        control: control.clone(),
        place: PcPlace::default(),
    };
    PcVerb::ALL
        .into_iter()
        .filter(|verb| {
            let step = step_of(PcAct {
                verb: *verb,
                at: control.at.0,
                text: Some(String::new()),
                replace: true,
            });
            step_refusal(&step, &look).is_none()
        })
        .collect()
}

fn row(control: PcControl, language: Option<&str>) -> PcRow {
    PcRow {
        at: control.at.0,
        depth: control.depth,
        role: control.role.word().to_owned(),
        can: verbs(&control, language),
        name: control.name,
        chars: control.value_chars,
        on: control.on,
        enabled: control.enabled,
    }
}

async fn read(
    shared: &Shared,
    actor: Option<SessionId>,
    find: Option<String>,
) -> Result<PcReply, SurfaceError> {
    ready(shared).await?;
    let _one = shared.pc.one_call.lock().await;
    let held = standing(shared, actor).await?;
    let app = held.app.clone();
    let tree = shared
        .pc
        .ask(move |driver| driver.read(&app, find.as_deref()))
        .await;
    let tree = match tree {
        Ok(tree) => tree,
        Err(err) => return Err(stopped(shared, held.id, &err).await),
    };
    standing(shared, actor).await?;
    let language = shared.pc.driver.language();
    let more = tree.more || tree.rows.len() > MAX_ROWS;
    Ok(PcReply::Read(PcView {
        app: held.view.app,
        ends_ms: held.view.ends_ms,
        rows: tree
            .rows
            .into_iter()
            .filter(|control| !is_secret(control))
            .take(MAX_ROWS)
            .map(|control| row(control, language.as_deref()))
            .collect(),
        more,
    }))
}

async fn stopped(shared: &Shared, id: u64, err: &PcError) -> SurfaceError {
    if *err == PcError::Gone {
        end(shared, id, "the app closed").await;
    } else if !shared.pc.holds(id) {
        return ended("the user stopped it, or its time or answer ended");
    }
    failed(err)
}

fn step_of(act: PcAct) -> PcStep {
    let at = PcRef(act.at);
    match act.verb {
        PcVerb::Press => PcStep::Press { at },
        PcVerb::SetText => PcStep::SetText {
            at,
            text: act.text.unwrap_or_default(),
            replace: act.replace,
        },
        PcVerb::Toggle => PcStep::Toggle { at },
        PcVerb::Select => PcStep::Select { at },
        PcVerb::Open => PcStep::Expand { at, open: true },
        PcVerb::Close => PcStep::Expand { at, open: false },
    }
}

fn step_refused(at: PcRef, why: &str) -> SurfaceError {
    no(
        SurfaceErrorCode::NotAllowed,
        &format!("{at} is left to the user: {why}"),
        "tell the user what to press or fill in there; do not look for another way to do it",
    )
}

async fn one_step(shared: &Shared, actor: Option<SessionId>, step: &PcStep) -> Result<(), Stopped> {
    let held = standing(shared, actor).await?;
    let (app, at) = (held.app.clone(), step.at());
    let look = match shared.pc.ask(move |driver| driver.look(&app, at)).await {
        Ok(look) => look,
        Err(err) => {
            note(shared, &held, step, None, Ran::No).await;
            return Err(stopped(shared, held.id, &err).await.into());
        }
    };
    let role = look.control.role.word();
    let language = shared.pc.driver.language();
    let why = language_refusal(language.as_deref()).or_else(|| step_refusal(step, &look));
    if let Some(why) = why {
        note(shared, &held, step, Some(role), Ran::No).await;
        return Err(step_refused(at, why).into());
    }
    let again = standing(shared, actor).await?;
    if again.id != held.id {
        return Err(ended("another app was approved").into());
    }
    let (app, todo) = (held.app.clone(), step.clone());
    let ran = shared
        .pc
        .ask(move |driver| driver.act(&app, &todo, &look.control))
        .await;
    let may_have_run = ran == Err(PcError::MayHaveRun);
    let result = match &ran {
        Ok(()) => Ran::Yes,
        Err(PcError::MayHaveRun) => Ran::Unknown,
        Err(_) => Ran::No,
    };
    note(shared, &held, step, Some(role), result).await;
    match ran {
        Ok(()) => Ok(()),
        Err(err) => Err(Stopped {
            err: stopped(shared, held.id, &err).await,
            may_have_run,
        }),
    }
}

async fn note(shared: &Shared, held: &Held, step: &PcStep, role: Option<&str>, ran: Ran) {
    let mut payload = json!({
        "app": used_app(&held.view.app),
        "step": step.word(),
        "role": role,
        "ran": ran.word(),
    });
    if let PcStep::SetText { text, replace, .. } = step {
        payload["chars"] = json!(text.chars().count());
        payload["replace"] = json!(replace);
    }
    publish(shared, held.view.session, HUB_STEP, payload).await;
}

async fn act(
    shared: &Shared,
    actor: Option<SessionId>,
    steps: Vec<PcAct>,
) -> Result<PcReply, SurfaceError> {
    ready(shared).await?;
    if steps.is_empty() || steps.len() > MAX_STEPS {
        return Err(no(
            SurfaceErrorCode::BadInput,
            &format!("`{PC_ACT}` takes 1 to {MAX_STEPS} steps"),
            "send fewer steps",
        ));
    }
    let _one = shared.pc.one_call.lock().await;
    let held = standing(shared, actor).await?;
    let total = steps.len();
    let mut result = Ok(());
    for (n, step) in steps.into_iter().map(step_of).enumerate() {
        if let Err(Stopped { err, may_have_run }) = one_step(shared, actor, &step).await {
            let before = match (n, may_have_run) {
                (0, false) => "nothing ran".to_owned(),
                (_, false) => format!("only the first {n} ran"),
                (0, true) => "it may have run".to_owned(),
                (_, true) => format!("it may have run, and the first {n} ran"),
            };
            result = Err(SurfaceError {
                message: format!(
                    "step {} of {total} stopped, {before}: {}",
                    n + 1,
                    err.message
                ),
                ..err
            });
            break;
        }
    }
    shared.pc.driver.drop_refs();
    result.map(|()| PcReply::Acted {
        app: held.view.app,
        steps: total,
    })
}

async fn release(shared: &Shared, actor: Option<SessionId>) -> Result<PcReply, SurfaceError> {
    let person = is_the_person(actor);
    if !person {
        ready(shared).await?;
    }
    let found = shared
        .pc
        .lease()
        .as_ref()
        .filter(|lease| person || Some(lease.owner) == actor)
        .map(|lease| lease.id);
    let why = if person {
        "the user pressed Stop"
    } else {
        "the agent is done with it"
    };
    let app = match found {
        Some(id) => end(shared, id, why).await.map(|lease| lease.app),
        None => None,
    };
    Ok(PcReply::Released { app })
}

fn busy(lease: &PcLease) -> SurfaceError {
    no(
        SurfaceErrorCode::Busy,
        &format!("session #{} is using an app now", lease.session.0),
        "forge_wait([\"pc.use.changed\"], 55), then ask again",
    )
}

fn free_for(shared: &Shared, me: SessionId) -> Result<(), SurfaceError> {
    match shared.pc.view() {
        Some(lease) if lease.session != me => Err(busy(&lease)),
        _ => Ok(()),
    }
}

async fn grant(
    shared: &Shared,
    actor: Option<SessionId>,
    goal: String,
    minutes: u32,
    seen: Option<PcSeen>,
) -> Result<PcReply, SurfaceError> {
    ready(shared).await?;
    let me = may_use(shared, actor).await?;
    let card = crate::surface_wire::card_print();
    let Some(seen) = seen.filter(|seen| {
        !agent_needs_approval(actor) && card.as_deref() == Some(seen.print().as_str())
    }) else {
        return Err(no(
            SurfaceErrorCode::NeedsApproval,
            "only the user's Allow on this card starts the use of an app",
            &format!("forge_do(\"{PC_USE}\", {{\"app\", \"goal\"}})"),
        ));
    };
    if !shared.approvals.watched_here() {
        return Err(ended("the Forge window closed"));
    }
    let turn = seen.turn;
    if shared.turns.session_turn(me).await != Some(turn) {
        return Err(ended(ANSWER_ENDED));
    }
    let app = app_id(&seen);
    let facts = shared
        .pc
        .ask({
            let app = app.clone();
            move |driver| driver.app(&app)
        })
        .await
        .map_err(|err| failed(&err))?;
    if let Some(what) = app_refusal(&facts, shared.pc.own.as_deref()) {
        return Err(never_offered(what));
    }
    let _one = shared.pc.one_call.lock().await;
    let old = {
        shared
            .pc
            .lease()
            .as_ref()
            .filter(|lease| lease.owner == me)
            .map(|lease| lease.id)
    };
    if let Some(old) = old {
        end(shared, old, "the user approved another use").await;
    }
    let minutes = minutes.clamp(1, MAX_MINUTES);
    let time = shared.pc.minute * minutes;
    let id = shared.pc.next.fetch_add(1, Ordering::Relaxed);
    let view = PcLease {
        app: facts.name,
        exe: app.exe.display().to_string(),
        goal,
        session: me,
        ends_ms: now_ms().saturating_add(i64::try_from(time.as_millis()).unwrap_or(0)),
    };
    {
        let mut slot = shared.pc.lease();
        if let Some(lease) = slot.as_ref() {
            return Err(busy(&lease.view));
        }
        *slot = Some(Lease {
            id,
            owner: me,
            turn,
            app,
            ends: Instant::now() + time,
            view: view.clone(),
        });
    }
    let payload = json!({ "app": used_app(&view.app), "state": "started", "minutes": minutes });
    publish(shared, me, HUB_CHANGED, payload).await;
    watch(shared, id);
    if shared.turns.session_turn(me).await != Some(turn) {
        end(shared, id, ANSWER_ENDED).await;
        return Err(ended(ANSWER_ENDED));
    }
    Ok(PcReply::Granted(view))
}

fn app_id(seen: &PcSeen) -> PcAppId {
    PcAppId {
        pid: seen.pid,
        started: seen.started,
        exe: seen.exe.clone(),
        judged: seen.judged.clone(),
    }
}

/// A file name may hold a line break, which would write lines of its own on the card.
fn one_line(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

fn never_offered(what: &str) -> SurfaceError {
    no(
        SurfaceErrorCode::NotAllowed,
        &format!("Forge never works in this app: it is {what}"),
        &format!("forge_read(\"{PC_APPS}\") lists the apps you may ask for"),
    )
}

pub(crate) async fn card_notes(
    shared: &Shared,
    call: &mut PcCall,
) -> Result<Vec<String>, SurfaceError> {
    let PcCall::Use {
        app,
        goal,
        minutes,
        seen,
    } = call
    else {
        return Ok(Vec::new());
    };
    ready(shared).await?;
    let me = may_use(shared, crate::surface_wire::current_actor()).await?;
    free_for(shared, me)?;
    let Some(turn) = shared.turns.session_turn(me).await else {
        return Err(ended(ANSWER_ENDED));
    };
    let named = |found: &PcApp| {
        found.name.to_lowercase() == app.to_lowercase() || found.id.pid.to_string() == *app
    };
    let (fine, never) = offered(shared).await?;
    let mut fits = fine.into_iter().filter(named);
    let Some(found) = fits.next() else {
        if let Some(what) = never
            .iter()
            .find(|found| named(found))
            .and_then(|found| app_refusal(found, shared.pc.own.as_deref()))
        {
            return Err(never_offered(what));
        }
        return Err(no(
            SurfaceErrorCode::NotFound,
            "no open app has this name or pid",
            &format!("forge_read(\"{PC_APPS}\") lists them; ask the user to open the app"),
        ));
    };
    if fits.next().is_some() {
        return Err(no(
            SurfaceErrorCode::BadInput,
            "two open apps have this name",
            &format!("give the pid from forge_read(\"{PC_APPS}\") as `app`"),
        ));
    }
    let mut notes = card_lines(
        "app",
        &format!("{} (pid {})", used_app(&found.name), found.id.pid),
    );
    let exe = found.id.exe.display().to_string();
    let (folder, file) = exe.rsplit_once(['\\', '/']).unwrap_or(("", &exe));
    notes.extend(card_lines("program", &used_app(file)));
    notes.extend(card_lines("in", &one_line(folder)));
    if let Some(folder) = &found.loose {
        notes.extend(card_lines(
            "careful",
            &format!(
                "you can write to {}, so another program could sit there under this name",
                one_line(&folder.display().to_string())
            ),
        ));
    }
    notes.push("every window of this program, new ones too".into());
    notes.push(
        "it can read what the app shows, press its buttons, type in its fields and replace text"
            .into(),
    );
    notes.push("what it reads goes to this chat's AI service".into());
    notes.push(format!(
        "it stops when this answer ends, after {minutes} min at most, when you work in the app, or when you press Stop"
    ));
    notes.extend(goal_lines(goal));
    *seen = Some(PcSeen {
        pid: found.id.pid,
        started: found.id.started,
        exe: found.id.exe,
        judged: found.id.judged,
        loose: found.loose.is_some(),
        turn,
    });
    Ok(notes)
}

pub(crate) async fn card_print(shared: &Shared, call: &PcCall) -> Option<String> {
    let PcCall::Use {
        seen: Some(seen), ..
    } = call
    else {
        return None;
    };
    let app = app_id(seen);
    match shared.pc.ask(move |driver| driver.app(&app)).await {
        Ok(_) => Some(seen.print()),
        Err(_) => Some("gone".to_owned()),
    }
}

#[derive(Default)]
pub(crate) struct Masker {
    calls: HashSet<String>,
}

impl Masker {
    pub(crate) fn hide(&mut self, event: &mut EngineEvent) {
        match event {
            EngineEvent::ToolCallStarted {
                id,
                name,
                input_summary,
            } => {
                let input = input_summary.as_str();
                let named = [PC_ACT, PC_READ, PC_APPS]
                    .into_iter()
                    .find(|id| input.contains(&format!("\"{id}\"")) || input.trim() == *id);
                let unknown = name.contains("forge_do") && !input.contains("\"action\"");
                if named.is_none() && !unknown {
                    return;
                }
                self.calls.insert(id.clone());
                let shown = match named {
                    Some(PC_ACT) => json!({ "action": PC_ACT }).to_string(),
                    Some(resource) => json!({ "resource": resource }).to_string(),
                    None => HIDDEN.to_owned(),
                };
                *input_summary = ToolSummary::truncate(&shown);
            }
            EngineEvent::ToolCallEnded {
                id, output_summary, ..
            } => {
                let known = self.calls.remove(id);
                if let Some(output) = output_summary
                    && (known
                        || output
                            .as_str()
                            .contains(untrusted_begin(APP_SOURCE).trim_end()))
                {
                    *output = ToolSummary::truncate(HIDDEN);
                }
            }
            _ => {}
        }
    }
}
