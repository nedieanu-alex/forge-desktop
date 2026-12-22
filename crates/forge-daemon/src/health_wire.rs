use forge_core::SessionId;
use forge_core::ipc::{IpcError, Reply};
use forge_core::ipc_health::{HealthCall, HealthReply, MoveBlocker};
use forge_core::ipc_m8::CallRefusal;

use crate::server::Shared;
use crate::{crash_view, doctor, updates};

const PEOPLE_ONLY: &str =
    "an agent checks for updates only after the user allows it on an approval card";

const ACK_PEOPLE_ONLY: &str = "only people dismiss the closed-unexpectedly notice";

const MOVE_PEOPLE_ONLY: &str = "only people move the data folder, from Settings › General";

fn answer(reply: HealthReply) -> Result<Reply, IpcError> {
    Ok(Reply::Health { reply })
}

fn either(result: Result<HealthReply, Box<HealthReply>>) -> Result<Reply, IpcError> {
    answer(result.unwrap_or_else(|reply| *reply))
}

fn from_person(actor: Option<SessionId>, shared: &Shared) -> bool {
    actor.is_none()
        && crate::surface_wire::current_workflow().is_none()
        && crate::surface_wire::current_device().is_none()
        && shared.ui.driver().is_none()
}

fn blocker(what: String, next: &str) -> MoveBlocker {
    MoveBlocker {
        what,
        next: next.to_owned(),
    }
}

fn run_blockers(automations: usize, audits: usize, evidence: usize) -> Vec<MoveBlocker> {
    let mut out = Vec::new();
    if automations > 0 {
        out.push(blocker(
            format!("{automations} automation run(s) are running"),
            "wait for them to finish, or cancel them in Automations, then choose Move… again",
        ));
    }
    if audits > 0 {
        out.push(blocker(
            format!("{audits} SEO audit(s) are running"),
            "wait for them to finish, or cancel them in the SEO app, then choose Move… again",
        ));
    }
    if evidence > 0 {
        out.push(blocker(
            format!("{evidence} evidence run(s) or capture(s) are running"),
            "wait for them to finish, or cancel them in Evidence, then choose Move… again",
        ));
    }
    out
}

pub(crate) async fn move_blockers(shared: &Shared) -> Vec<MoveBlocker> {
    let mut out = Vec::new();
    match crate::activity::current_rows(shared).await {
        Ok((rows, names)) => {
            let busy: Vec<String> = rows
                .iter()
                .filter(|row| row.running > 0)
                .map(|row| {
                    let name = names
                        .iter()
                        .find(|(id, _)| *id == row.project)
                        .map_or_else(|| format!("project #{}", row.project.0), |(_, n)| n.clone());
                    format!("{name} ({} running)", row.running)
                })
                .collect();
            if !busy.is_empty() {
                out.push(blocker(
                    format!("agents are working: {}", busy.join(", ")),
                    &format!(
                        "{}, then choose Move… again",
                        forge_core::surface::health::STOP_AGENTS_FIRST
                    ),
                ));
            }
        }
        Err(err) => out.push(blocker(
            format!("Forge could not read what is running ({err})"),
            "try Move… again in a moment",
        )),
    }
    out.extend(run_blockers(
        shared.workflow_runs.running_count(),
        shared.seo_runs.running_count(),
        shared.evidence_runs.running_count(),
    ));
    out
}

pub(crate) async fn handle(
    shared: &Shared,
    actor: Option<SessionId>,
    call: HealthCall,
) -> Result<Reply, IpcError> {
    match call {
        HealthCall::Doctor => either(
            doctor::gather(shared)
                .await
                .map(|report| HealthReply::Doctor(Box::new(report))),
        ),
        HealthCall::CrashReports { name: None } => {
            either(crash_view::list(shared).await.map(HealthReply::Crashes))
        }
        HealthCall::CrashReports { name: Some(name) } => either(
            crash_view::read(shared, &name)
                .await
                .map(|text| HealthReply::Crash { name, text }),
        ),
        HealthCall::Updates => either(updates::status(shared).await.map(HealthReply::Updates)),
        HealthCall::UpdateCheck => {
            if shared.ui.driver().is_some() || crate::surface_wire::agent_needs_approval(actor) {
                return answer(HealthReply::Refused(CallRefusal::PeopleOnly {
                    why: PEOPLE_ONLY.to_owned(),
                }));
            }
            either(updates::check_now(shared).await.map(HealthReply::Updates))
        }
        HealthCall::CrashSummary => either(
            crash_view::summary_of(shared)
                .await
                .map(HealthReply::CrashSummary),
        ),
        HealthCall::MoveCheck { .. } => {
            if !from_person(actor, shared) {
                return answer(HealthReply::Refused(CallRefusal::PeopleOnly {
                    why: MOVE_PEOPLE_ONLY.to_owned(),
                }));
            }
            let blockers = move_blockers(shared).await;
            answer(HealthReply::MoveBlockers(blockers))
        }
        HealthCall::AckCrash { name } => {
            if !from_person(actor, shared) {
                return answer(HealthReply::Refused(CallRefusal::PeopleOnly {
                    why: ACK_PEOPLE_ONLY.to_owned(),
                }));
            }
            either(
                crash_view::ack(shared, &name)
                    .await
                    .map(HealthReply::CrashSummary),
            )
        }
    }
}
