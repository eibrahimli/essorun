use super::*;
use crate::clock::{DAY, MINUTE};
use essorun_core::api::{ProjectSettings, SessionInfo, SessionState};

fn row(
    machine: &MachineId,
    title: &str,
    state: SessionState,
    changed: Moment,
    archived: bool,
    job: bool,
) -> SessionRow {
    let key = Key {
        machine: machine.clone(),
        id: Id::random(),
    };
    SessionRow {
        session: Session {
            info: SessionInfo {
                new_worktree: true,
                id: key.id.clone(),
                project: "shop".into(),
                title: title.into(),
                agent: "codex".into(),
                state,
                archived,
                created: changed,
                changed,
                branch: "shop".into(),
                workspace: Default::default(),
                newest: 0,
                run: job.then(Id::random),
                settings: Default::default(),
            },
            changed_files: Some(1),
            mode: None,
        },
        key,
        since: changed,
    }
}

#[test]
fn the_list_expires_earlier_sessions_and_groups_machines_by_project_name() {
    let clock = Clock::manual(Moment(DAY * 2), jiff::tz::TimeZone::UTC);
    let now = clock.now();
    let mut vps = Machine::new(MachineId("vps".into()), "VPS".into());
    let mut mac = Machine::new(MachineId("mac".into()), "Mac".into());
    let project = ProjectSettings {
        name: "shop".into(),
        folder: Default::default(),
        main_branch: None,
        copy: Vec::new(),
        setup: None,
        check: None,
    };
    vps.projects.push(project.clone());
    mac.projects.push(project);
    for one in [
        row(
            &vps.id,
            "Old but open",
            SessionState::Working,
            Moment(now.0 - 2 * DAY),
            false,
            false,
        ),
        row(
            &vps.id,
            "Yesterday",
            SessionState::Ready,
            Moment(now.0 - DAY + 1),
            false,
            false,
        ),
        row(&vps.id, "Archived", SessionState::Ready, now, true, false),
        row(
            &vps.id,
            "Job session",
            SessionState::Ready,
            now,
            false,
            true,
        ),
    ] {
        vps.sessions.insert(one.key.id.clone(), one);
    }
    let machines = [vps, mac];
    let memory = Memory::default();
    let projects = catalogue::projects(&machines, &memory, now);
    assert_eq!(projects[0].machines.len(), 2);
    assert_eq!(
        projects[0]
            .sessions
            .iter()
            .map(|one| one.session.info.title.as_str())
            .collect::<Vec<_>>(),
        ["Old but open", "Yesterday"]
    );
    let after = catalogue::projects(&machines, &memory, Moment(now.0 + 1));
    assert_eq!(after[0].sessions.len(), 1);
    let project = catalogue::project_sessions(&machines, "shop");
    assert_eq!(
        (
            project.open.len(),
            project.earlier.len(),
            project.archived.len()
        ),
        (1, 1, 1)
    );
    assert_eq!(
        project.earlier[0].files().as_deref(),
        Some("1 file changed")
    );
}

#[test]
fn the_most_recent_question_is_first_and_dates_use_the_shared_clock() {
    let clock = Clock::manual(Moment(DAY * 2), jiff::tz::TimeZone::UTC);
    let mut machine = Machine::new(MachineId("mac".into()), "Mac".into());
    for (name, minutes) in [("First", 12), ("Second", 2)] {
        let row = row(
            &machine.id,
            name,
            SessionState::NeedsYou,
            Moment(clock.now().0 - MINUTE * minutes),
            false,
            false,
        );
        machine.sessions.insert(row.key.id.clone(), row);
    }
    let machines = [machine];
    let needs = catalogue::needs_you(&machines);
    assert_eq!(needs[0].time(&clock), "2 min");
    assert_eq!(needs[1].time(&clock), "12 min");
    let project = catalogue::project_sessions(&machines, "shop");
    assert_eq!(project.open[0].time(&clock), "needs you, 12 min");
    clock.advance(Duration::from_secs(60));
    assert_eq!(needs[0].time(&clock), "3 min");
    assert_eq!(clock.date(Moment(DAY)), "Yesterday");
    assert_eq!(clock.date(Moment(0)), "1 Jan");
}

#[test]
fn long_times_use_hours_and_days_and_another_day_is_named() {
    let clock = Clock::manual(Moment(DAY * 2 + MINUTE * 300), jiff::tz::TimeZone::UTC);
    for (minutes, text) in [
        (59, "59 min"),
        (60, "1 h"),
        (1439, "23 h"),
        (1440, "1 day"),
        (2880, "2 days"),
    ] {
        let since = Moment(clock.now().0 - minutes * MINUTE);
        assert_eq!(crate::clock::age(since, clock.now()), text);
    }
    assert_eq!(clock.time(Moment(DAY * 2 + MINUTE * 252)), "04:12");
    assert_eq!(clock.time(Moment(DAY + MINUTE * 252)), "2 Jan 04:12");
}

#[test]
fn waiting_jobs_need_the_user_and_their_time_is_refreshed() {
    let clock = Clock::manual(Moment(DAY * 2), jiff::tz::TimeZone::UTC);
    let mut machine = Machine::new(MachineId("mac".into()), "Mac".into());
    for state in [
        SessionState::NeedsYou,
        SessionState::Interrupted,
        SessionState::Working,
    ] {
        let row = row(&machine.id, "Job", state, clock.now(), false, true);
        machine.sessions.insert(row.key.id.clone(), row);
    }
    let machines = [machine];
    assert_eq!(catalogue::needs_you(&machines).len(), 2);
    assert_eq!(
        catalogue::next_change(&machines, &clock),
        Some(Moment(clock.now().0 + MINUTE))
    );
}

#[test]
fn a_mac_keeps_its_picture_with_a_longer_name() {
    for (name, mac) in [("Mac", true), ("Mac mini", true), ("Machine 2", false)] {
        assert_eq!(
            Machine::new(MachineId("a".into()), name.into()).is_mac(),
            mac
        );
    }
}

#[test]
fn a_session_keeps_the_time_of_its_state_when_its_machine_comes_back() {
    let old = row(
        &MachineId("vps".into()),
        "Long work",
        SessionState::Working,
        Moment(0),
        false,
        false,
    );
    let mut session = old.session.clone();
    session.info.changed = Moment(5 * MINUTE);
    assert_eq!(since(Some(&old), &session), Moment(0));
    session.info.state = SessionState::NeedsYou;
    assert_eq!(since(Some(&old), &session), Moment(5 * MINUTE));
}
