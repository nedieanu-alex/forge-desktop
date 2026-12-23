use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::types::{
    Can, PcApp, PcAppId, PcControl, PcDriver, PcError, PcLook, PcPlace, PcRef, PcStep, PcTree, Role,
};

#[derive(Debug, Clone)]
pub struct FakeControl {
    pub control: PcControl,
    pub place: PcPlace,
}

impl FakeControl {
    pub fn new(role: Role, name: &str) -> Self {
        let press = matches!(
            role,
            Role::Button | Role::SplitButton | Role::Tab | Role::MenuItem | Role::Link
        );
        FakeControl {
            control: PcControl {
                at: PcRef(0),
                depth: 1,
                role,
                name: name.to_owned(),
                id: String::new(),
                class: String::new(),
                help: String::new(),
                enabled: true,
                password: false,
                value_chars: role.holds_text().then_some(0),
                many_lines: role == Role::Document,
                on: None,
                can: Can {
                    press,
                    set_text: role.holds_text(),
                    toggle: role == Role::CheckBox,
                    select: matches!(role, Role::ListItem | Role::RadioButton | Role::Tab),
                    expand: matches!(role, Role::ComboBox | Role::TreeItem),
                },
            },
            place: PcPlace::default(),
        }
    }
}

#[derive(Debug, Default)]
struct State {
    apps: Vec<PcApp>,
    controls: Vec<FakeControl>,
    refs: Vec<PcControl>,
    done: Vec<PcStep>,
    calls: usize,
    rested: usize,
    person_in: Option<PcAppId>,
    fails: Option<PcError>,
    step_fails: Option<PcError>,
    language: Option<String>,
    on_step: Vec<FakeControl>,
}

#[derive(Debug, Default)]
pub struct FakePc(Mutex<State>);

impl FakePc {
    pub fn new(apps: Vec<PcApp>, controls: Vec<FakeControl>) -> Self {
        FakePc(Mutex::new(State {
            apps,
            controls,
            language: Some("en-US".to_owned()),
            ..State::default()
        }))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set_apps(&self, apps: Vec<PcApp>) {
        self.state().apps = apps;
    }

    pub fn set_controls(&self, controls: Vec<FakeControl>) {
        self.state().controls = controls;
    }

    pub fn after_next_step(&self, controls: Vec<FakeControl>) {
        self.state().on_step = controls;
    }

    pub fn person_uses(&self, app: Option<PcAppId>) {
        self.state().person_in = app;
    }

    pub fn fail_with(&self, err: Option<PcError>) {
        self.state().fails = err;
    }

    pub fn fail_next_step(&self, err: PcError) {
        self.state().step_fails = Some(err);
    }

    pub fn speak(&self, language: Option<&str>) {
        self.state().language = language.map(str::to_owned);
    }

    pub fn done(&self) -> Vec<PcStep> {
        self.state().done.clone()
    }

    pub fn calls(&self) -> usize {
        self.state().calls
    }

    pub fn rested(&self) -> usize {
        self.state().rested
    }

    fn call(&self) -> Result<MutexGuard<'_, State>, PcError> {
        let mut state = self.state();
        state.calls += 1;
        match &state.fails {
            Some(err) => Err(err.clone()),
            None => Ok(state),
        }
    }
}

fn found(state: &State, app: &PcAppId) -> Result<PcApp, PcError> {
    state
        .apps
        .iter()
        .find(|known| known.id == *app)
        .cloned()
        .ok_or(PcError::Gone)
}

fn now(state: &State, at: PcRef) -> Result<FakeControl, PcError> {
    let index = (at.0 as usize).checked_sub(1).ok_or(PcError::Stale(at))?;
    let seen = state.refs.get(index).ok_or(PcError::Stale(at))?;
    let mut control = state
        .controls
        .get(index)
        .cloned()
        .ok_or(PcError::Stale(at))?;
    control.control.at = at;
    if control.control.is_still(seen) {
        Ok(control)
    } else {
        Err(PcError::Stale(at))
    }
}

impl PcDriver for FakePc {
    fn apps(&self) -> Result<Vec<PcApp>, PcError> {
        Ok(self.call()?.apps.clone())
    }

    fn app(&self, app: &PcAppId) -> Result<PcApp, PcError> {
        let mut state = self.state();
        state.calls += 1;
        found(&state, app)
    }

    fn read(&self, app: &PcAppId, find: Option<&str>) -> Result<PcTree, PcError> {
        let mut state = self.call()?;
        found(&state, app)?;
        let refs: Vec<PcControl> = (1_u32..)
            .zip(&state.controls)
            .map(|(n, control)| PcControl {
                at: PcRef(n),
                ..control.control.clone()
            })
            .collect();
        state.refs.clone_from(&refs);
        let find = find.map(str::to_lowercase);
        let rows: Vec<PcControl> = refs
            .into_iter()
            .filter(|row| {
                find.as_ref()
                    .is_none_or(|find| row.name.to_lowercase().contains(find))
            })
            .collect();
        Ok(PcTree {
            more: rows.len() > crate::MAX_ROWS,
            rows: rows.into_iter().take(crate::MAX_ROWS).collect(),
        })
    }

    fn look(&self, app: &PcAppId, at: PcRef) -> Result<PcLook, PcError> {
        let state = self.call()?;
        found(&state, app)?;
        let control = now(&state, at)?;
        Ok(PcLook {
            control: control.control,
            place: control.place,
        })
    }

    fn act(&self, app: &PcAppId, step: &PcStep, seen: &PcControl) -> Result<(), PcError> {
        let mut state = self.call()?;
        found(&state, app)?;
        let now = now(&state, step.at())?.control;
        let read = &state.refs[step.at().0 as usize - 1];
        if !step.still_fits(read, &now) || !step.still_fits(seen, &now) {
            return Err(PcError::Stale(step.at()));
        }
        if let Some(err) = state.step_fails.take() {
            return Err(err);
        }
        state.done.push(step.clone());
        if !state.on_step.is_empty() {
            state.controls = std::mem::take(&mut state.on_step);
        }
        Ok(())
    }

    fn person_is_in(&self, app: &PcAppId) -> Result<bool, PcError> {
        Ok(self.state().person_in.as_ref() == Some(app))
    }

    fn language(&self) -> Option<String> {
        self.state().language.clone()
    }

    fn drop_refs(&self) {
        self.state().refs.clear();
    }

    fn rest(&self) {
        let mut state = self.state();
        state.refs.clear();
        state.rested += 1;
    }
}
