//! Terminal prompts for the shared computer client.

use std::io::{self, BufRead};

use essorun_client::computer::{
    CheckedRecovery, Computer, EditOutcome, Error, Member, PendingEdit, RecoveryCheck, StartMode,
    computer_name,
};
use essorun_core::devices::Kind;
use zeroize::Zeroizing;

use crate::{
    arguments::{AddMember, Setup},
    commands::{can_confirm, confirm},
    line::{Result, Trouble},
    screen,
    typing::Mode,
};

pub async fn setup(args: Setup) -> Result<()> {
    require_terminal()?;
    let mut computer = Computer::find()?;
    if let Some(waiting) = computer.waiting_start()? {
        if waiting.address != args.server {
            return Err(Error::OtherServer.into());
        }
        if !computer.check_start().await? {
            show_approval(waiting.first, &waiting.approval_words);
            if !confirm("Send the saved setup again? Type yes to continue. ") {
                return Err(cancelled());
            }
            computer.resume_start().await?;
        }
        setup_done(waiting.first);
        return Ok(());
    }

    let name = args.name.unwrap_or_else(|| {
        computer
            .joining()
            .filter(|(server, _)| *server == args.server)
            .map_or_else(computer_name, |(_, name)| name.clone())
    });
    if args.join {
        let offer = computer.offer_computer(args.server, name).await?;
        screen::line("Enter this code on your connected computer.");
        screen::line(&offer.code);
        screen::line("Compare these words before adding this computer.");
        screen::line(&offer.words);
        let welcome = computer.wait_for_computer().await?;
        screen::line("Compare these words after adding this computer.");
        screen::line(welcome.words());
        if !confirm("Do the six words match? Type yes to connect this computer. ") {
            computer.decline_join()?;
            return Err(Trouble::text(
                "Pairing cancelled. Check the list on the computer that was adding this one",
            ));
        }
        computer.join_computer(welcome).await?;
        screen::line("This computer is paired.");
        return Ok(());
    }

    let hidden = Mode::hidden().map_err(Trouble::text)?;
    let old = if args.with_words {
        Some(secret("Enter your 24 recovery words. ")?)
    } else {
        None
    };
    let mode = if let Some(old) = &old {
        StartMode::WithWords(old.trim())
    } else if args.new_start {
        StartMode::Again
    } else {
        StartMode::First
    };
    let first = matches!(mode, StartMode::First);
    let draft = computer.prepare_start(args.server, name, mode).await?;
    drop(old);
    if !draft.source_complete() {
        screen::line("Some older session keys or device names are missing.");
    }
    let answers = check_words(&draft.words(), draft.positions(), |answers| {
        draft.matches(answers)
    })?;
    let checked = draft.check(answers.each_ref().map(|one| one.as_str()))?;
    drop(hidden);
    show_approval(first, checked.approval_words());
    computer.start(checked).await?;
    setup_done(first);
    Ok(())
}

fn show_approval(first: bool, words: &str) {
    if first {
        screen::line("Waiting for approval from first-start on the server.");
    } else {
        screen::line("Waiting for approval from new-start on the server.");
    }
    screen::line("Compare these words with the server.");
    screen::line(words);
}

fn setup_done(first: bool) {
    screen::line("This computer is set up.");
    if !first {
        screen::line("Pair your other devices and machines again.");
    }
}

pub async fn members(machines: bool) -> Result<()> {
    let mut computer = Computer::find()?;
    let snapshot = computer.members().await?;
    let rows = if machines {
        &snapshot.machines
    } else {
        &snapshot.devices
    };
    if rows.is_empty() {
        screen::line(if machines {
            "No machines."
        } else {
            "No devices."
        });
    }
    for row in rows {
        show_member(row);
    }
    if !snapshot.keys_complete {
        screen::line("Some session keys or device names are missing.");
    }
    if !snapshot.recovery_uses.is_empty() {
        screen::line("The server has a record of access with the recovery words.");
    }
    computer.mark_shown(&snapshot, machines)?;
    Ok(())
}

fn show_member(member: &Member) {
    let kind = match member.kind {
        Kind::Machine => "machine",
        Kind::Computer => "computer",
        Kind::Phone => "phone",
    };
    let new = if member.new { "New. " } else { "" };
    let presence = if member.online { "online" } else { "offline" };
    let confirmation = if member.confirmed {
        ""
    } else {
        " · not confirmed"
    };
    let added = member.added_by.as_ref().map_or_else(
        || "who added it is unknown".into(),
        |name| format!("added by {name}"),
    );
    screen::line(&format!(
        "{new}{} ({}) · {kind} · {presence} · {added}{confirmation}",
        member.name, member.id,
    ));
}

pub async fn add(add: AddMember) -> Result<()> {
    require_terminal()?;
    let mut computer = Computer::find()?;
    if let Some(done) = resume_edit(&mut computer, PendingEdit::Add).await? {
        return show_edit(done);
    }
    let (kind, code) = match add {
        AddMember::Machine { code } => (Kind::Machine, Zeroizing::new(code)),
        AddMember::Computer { code } => (Kind::Computer, Zeroizing::new(code)),
    };
    let offer = computer.read_offer(&code, kind).await?;
    screen::line(&format!("Add {}?", offer.name()));
    screen::line("Compare these words before adding the device.");
    screen::line(&offer.words());
    if !confirm("Do the six words match? Type yes to add it. ") {
        return Err(cancelled());
    }
    show_edit(computer.add(offer).await?)
}

pub async fn remove(name: &str) -> Result<()> {
    require_terminal()?;
    let mut computer = Computer::find()?;
    if let Some(done) = resume_edit(&mut computer, PendingEdit::Remove).await? {
        show_edit(done)?;
        return waiting_machines(&mut computer).await;
    }
    let review = computer.review_removal(name).await?;
    screen::line(&format!("Remove {}?", review.member.name));
    if !review.added.is_empty() {
        screen::line("Review the devices and machines it helped add.");
        for member in &review.added {
            show_member(member);
        }
    }
    if !confirm("Type yes to remove it. ") {
        return Err(cancelled());
    }
    let name = review.member.name.clone();
    let words = if review.needs_words {
        screen::line("This device set the current recovery words. Save new ones to remove it.");
        Some(new_recovery()?)
    } else {
        None
    };
    computer.remove(review, words).await?;
    screen::line(&format!("Removed {name}."));
    waiting_machines(&mut computer).await
}

async fn waiting_machines(computer: &mut Computer) -> Result<()> {
    let snapshot = computer.members().await?;
    let mut waiting = snapshot
        .machines
        .iter()
        .filter(|member| !member.confirmed)
        .peekable();
    if waiting.peek().is_none() {
        screen::line("All remaining machines have confirmed this list.");
    } else {
        screen::line("These machines have yet to confirm this list.");
        for machine in waiting {
            show_member(machine);
        }
    }
    Ok(())
}

pub async fn new_words() -> Result<()> {
    require_terminal()?;
    let mut computer = Computer::find()?;
    if let Some(done) = resume_edit(&mut computer, PendingEdit::NewWords).await? {
        return show_edit(done);
    }
    computer.members().await?;
    let words = new_recovery()?;
    show_edit(computer.new_words(words).await?)
}

async fn resume_edit(computer: &mut Computer, kind: PendingEdit) -> Result<Option<EditOutcome>> {
    match computer.pending_edit() {
        None => Ok(None),
        Some((saved, target)) if saved == kind => {
            let target = target.cloned();
            if let Some(done) = computer.check_edit(false).await? {
                return Ok(Some(done));
            }
            if let Some(target) = target {
                screen::line(&format!(
                    "There is a saved change for {target} from an earlier run."
                ));
            } else {
                screen::line("There is a saved change from an earlier run.");
            }
            if !confirm("Finish that change? Type yes to continue. ") {
                return Err(cancelled());
            }
            computer.check_edit(true).await.map_err(Into::into)
        }
        Some(_) => Err(Trouble::text(
            "Finish the saved change with the command that started it",
        )),
    }
}

fn show_edit(outcome: EditOutcome) -> Result<()> {
    match outcome {
        EditOutcome::Added { words } => {
            screen::line("Compare these words after adding the device.");
            screen::line(&words);
            screen::line("Confirm the words on the device you added.");
        }
        EditOutcome::Removed { name } => screen::line(&format!("Removed {name}.")),
        EditOutcome::NewWords => screen::line("The new recovery words are in use."),
    }
    Ok(())
}

fn new_recovery() -> Result<CheckedRecovery> {
    let _hidden = Mode::hidden().map_err(Trouble::text)?;
    let recovery = RecoveryCheck::new()?;
    let answers = check_words(&recovery.words(), recovery.positions(), |answers| {
        recovery.matches(answers)
    })?;
    Ok(recovery.check(answers.each_ref().map(|one| one.as_str()))?)
}

fn check_words(
    words: &str,
    positions: [usize; 3],
    matches: impl Fn([&str; 3]) -> bool,
) -> Result<[Zeroizing<String>; 3]> {
    loop {
        screen::line("Save these 24 recovery words.");
        screen::line(words);
        let [one, two, three] = positions;
        let answers = [
            secret(&format!("Word {one}? "))?,
            secret(&format!("Word {two}? "))?,
            secret(&format!("Word {three}? "))?,
        ];
        if matches(answers.each_ref().map(|one| one.as_str())) {
            return Ok(answers);
        }
        screen::line("The three recovery words did not match. Try again.");
    }
}

fn secret(prompt: &str) -> Result<Zeroizing<String>> {
    screen::piece(prompt);
    let mut answer = Zeroizing::new(String::new());
    let read = io::stdin()
        .lock()
        .read_line(&mut answer)
        .map_err(Trouble::text)?;
    screen::line("");
    if read == 0 {
        Err(cancelled())
    } else {
        Ok(answer)
    }
}

fn require_terminal() -> Result<()> {
    if !can_confirm() {
        return Err(Trouble::text(
            "this command needs a terminal so you can check words and confirm changes",
        ));
    }
    Ok(())
}

fn cancelled() -> Trouble {
    Trouble::text("cancelled")
}
