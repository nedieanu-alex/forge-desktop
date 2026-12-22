use forge_core::ipc_evidence::{FindingStatus, REASON_MAX};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MoveError {
    #[error("a {from} finding can only move to {}", words(.valid))]
    NotAllowed {
        from: FindingStatus,
        to: FindingStatus,
        valid: Vec<FindingStatus>,
    },
    #[error("dismissing needs a reason")]
    ReasonNeeded,
    #[error("the reason is longer than {REASON_MAX} characters")]
    ReasonTooLong,
}

fn words(valid: &[FindingStatus]) -> String {
    valid
        .iter()
        .map(|status| status.as_str())
        .collect::<Vec<_>>()
        .join(" or ")
}

pub fn next(from: FindingStatus) -> &'static [FindingStatus] {
    match from {
        FindingStatus::New => &[FindingStatus::Planned, FindingStatus::Dismissed],
        FindingStatus::Planned => &[
            FindingStatus::Built,
            FindingStatus::Dismissed,
            FindingStatus::New,
        ],
        FindingStatus::Built => &[FindingStatus::Planned],
        FindingStatus::Dismissed => &[FindingStatus::New],
    }
}

pub fn check_move(
    from: FindingStatus,
    to: FindingStatus,
    reason: Option<&str>,
) -> Result<(), MoveError> {
    let valid = next(from);
    if !valid.contains(&to) {
        return Err(MoveError::NotAllowed {
            from,
            to,
            valid: valid.to_vec(),
        });
    }
    let reason = reason.map(str::trim).filter(|text| !text.is_empty());
    if reason.is_some_and(|text| text.chars().count() > REASON_MAX) {
        return Err(MoveError::ReasonTooLong);
    }
    if to == FindingStatus::Dismissed && reason.is_none() {
        return Err(MoveError::ReasonNeeded);
    }
    Ok(())
}
