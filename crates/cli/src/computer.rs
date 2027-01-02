//! Terminal prompts for the shared computer client.

use std::io::{self, BufRead};

use essorun_client::computer::{
    CheckedRecovery, Computer, EditOutcome, Error, Member, PendingEdit, PendingOperation,
    RecoveryCheck, StartMode, computer_name,
};
use essorun_core::{
    Refused,
    address::ServerAddress,
    api::{LocalRequest, Reply},
    devices::Kind,
    pairing::StartCode,
};
use zeroize::Zeroizing;

use crate::{
    arguments::{AddMember, Setup},
    commands::{can_confirm, confirm},
    line::{Line, Result, Trouble, base_folder},
    screen,
    typing::Mode,
};

pub(crate) async fn move_to(line: &Line, supplied: Option<ServerAddress>) -> Result<()> {
    let server = server_line(supplied)?;
    let folder = base_folder()?;
    let mut incomplete = false;
    let source = match line.local(&LocalRequest::MoveSource).await {
        Ok(Reply::MoveSource { source }) => source,
        Err(Trouble::NotRunning)
            if !folder
                .join("private/daemon.db")
                .try_exists()
                .map_err(Trouble::text)? =>
        {
            None
        }
        result => {
            let error = result
                .err()
                .unwrap_or_else(|| Trouble::text("The daemon sent an unexpected reply."));
            screen::error(&format!("The machine pairing could not be moved. {error}"));
            incomplete = true;
            None
        }
    };
    let mut computer = match Computer::open(&folder) {
        Ok(computer) if computer.address().is_some() => Some(computer),
        Ok(_) => None,
        Err(error) => {
            screen::error(&format!(
                "The computer profile could not be opened. {error}"
            ));
            incomplete = true;
            None
        }
    };
    if source.is_none() && computer.is_none() {
        return Err(Trouble::text(
            "There is no saved machine pairing or computer profile available to move.",
        ));
    }
    require_terminal()?;
    if let Some(source) = &source {
        show_move("The machine pairing", &source.endpoint, source.pin, &server);
    }
    if let Some(old) = computer.as_ref().and_then(Computer::address) {
        show_move(
            "The computer profile",
            old,
            old.keys().map(|(pin, _)| pin.to_bytes()),
            &server,
        );
    }
    if !confirm("Type yes to continue. ") {
        return Err(cancelled());
    }

    let mut saved = false;
    if let Some(source) = source {
        match line
            .local(&LocalRequest::Move {
                source,
                server: server.clone(),
            })
            .await
        {
            Ok(Reply::Done) => {
                screen::line("The machine pairing uses the new server line.");
                saved = true;
            }
            result => {
                let error = result
                    .err()
                    .unwrap_or_else(|| Trouble::text("The daemon sent an unexpected reply."));
                screen::error(&format!("The machine pairing did not move. {error}"));
                incomplete = true;
            }
        }
    }
    if let Some(computer) = computer.as_mut() {
        let from = computer.address().cloned().unwrap();
        let result = if from == server {
            Ok(())
        } else {
            computer.move_to(&from, server).await
        };
        match result {
            Ok(()) => {
                screen::line("The computer profile uses the new server line.");
                saved = true;
            }
            Err(error) => {
                screen::error(&format!("The computer profile did not move. {error}"));
                if let Some(advice) = move_advice(&error) {
                    screen::error(advice);
                }
                incomplete = true;
            }
        }
    }
    if incomplete {
        return Err(Trouble::text(if saved {
            "Run essorun move again to finish the move."
        } else {
            "The move did not finish."
        }));
    }
    Ok(())
}

fn move_advice(error: &Error) -> Option<&'static str> {
    match error {
        Error::Refused(Refused::Older) => Some(
            "Run sudo essorun-server --folder <path> new-start on the server and essorun setup --new-start on the computer with the latest list. Then pair your other devices and machines again.",
        ),
        Error::DifferentList => Some(
            "If the server came back from a backup and this computer has the latest list, run sudo essorun-server --folder <path> new-start on the server and essorun setup --new-start on this computer. Then pair your other devices and machines again. If the server has the list you want to keep, pair this computer with essorun setup --server '<line>' --join.",
        ),
        Error::Removed | Error::RemovalNotice(_) => {
            Some("Pair this computer again with essorun setup --server '<line>' --join.")
        }
        _ => None,
    }
}

#[test]
fn move_advice_distinguishes_a_restored_backup_from_a_needed_pairing() {
    let advice = move_advice(&Error::DifferentList).unwrap();
    assert!(advice.contains("latest list"));
    assert!(advice.contains("essorun setup --new-start"));
    assert!(advice.contains("essorun setup --server '<line>' --join"));
    assert!(
        !move_advice(&Error::Removed)
            .unwrap()
            .contains("--new-start")
    );
}

fn show_move(label: &str, old: &ServerAddress, pin: Option<[u8; 16]>, new: &ServerAddress) {
    screen::line(&format!("{label} will move from {old} to {new}."));
    let new_pin = new.keys().map(|(pin, _)| pin.to_bytes());
    if pin.is_none() {
        screen::line(
            "The old address had no server key. This line must come from the administrator's own terminal.",
        );
    } else if pin != new_pin {
        screen::line(
            "This line has another server key. It must come from the administrator's own terminal.",
        );
    }
}

pub async fn setup(args: Setup) -> Result<()> {
    let server = server_line(args.server)?;
    require_terminal()?;
    let mut computer = Computer::find()?;
    if args.join && computer.confirming_join(&server) {
        if let Err(error) = computer.resume_join_confirmation(&server).await {
            return Err(Trouble::text(format!(
                "{} To forget the saved confirmation, run essorun forget-pending.",
                crate::sentence(&error.to_string())
            )));
        }
        screen::line("This computer is paired.");
        checkpoint_cleanup(&mut computer);
        return Ok(());
    }
    if let Some(waiting) = computer.waiting_start()? {
        if !waiting.address.same_server(&server)
            || args.join
            || (waiting.first && (args.new_start || args.with_words))
        {
            return Err(Error::PendingStart.into());
        }
        if waiting.address != server {
            computer.use_start_address(&server)?;
        }
        match computer.check_start().await {
            Ok(true) => {
                setup_done(waiting.first);
                checkpoint_cleanup(&mut computer);
                return Ok(());
            }
            Ok(false) => {
                show_approval(waiting.first, &waiting.approval_words);
                if confirm("Send the saved setup again? Type yes to continue. ") {
                    let code = start_code()?;
                    match computer.resume_start(&code).await {
                        Ok(()) => {
                            setup_done(waiting.first);
                            checkpoint_cleanup(&mut computer);
                            return Ok(());
                        }
                        Err(error) => screen::line(&crate::sentence(&error.to_string())),
                    }
                }
            }
            Err(error) => screen::line(&crate::sentence(&error.to_string())),
        }
        return ask_to_forget(&mut computer);
    }

    let code = if args.new_start || args.with_words {
        let mode = if args.new_start {
            StartMode::Again
        } else {
            StartMode::WithWords("")
        };
        computer.check_start_mode(&server, &mode)?;
        Some(start_code()?)
    } else {
        None
    };
    let continuing_join = args.join
        && computer
            .joining()
            .is_some_and(|(address, _)| address.same_server(&server));
    if let Some(old) = computer.address().filter(|old| *old != &server).cloned()
        && !continuing_join
    {
        let review = computer
            .review_address_for_setup(&server, code.as_ref())
            .await?;
        let same_list = review.same_list();
        let restarting = args.new_start || args.with_words;
        let prompt = if restarting && !old.same_server(&server) {
            if old.without_keys() == server.without_keys() {
                format!(
                    "The server at {server} has a different key now. Use this computer's saved keys to start again? Type yes to continue. "
                )
            } else {
                format!(
                    "This computer will leave {old} and start again at {server} with its saved keys. Type yes to continue. "
                )
            }
        } else if same_list && review.older() {
            "This server shows an older copy of your signed list. Keep your saved list and use this address? Type yes to continue. ".into()
        } else if same_list {
            "The server shows your signed list. Use this address? Type yes to continue. ".into()
        } else if restarting {
            "Use this computer's saved keys to start again at this server? Type yes to continue. "
                .into()
        } else {
            "This computer will lose its keys for the old server after setup or pairing on the new one. Type yes to continue. ".into()
        };
        if same_list && !restarting {
            show_move(
                "The computer profile",
                &old,
                old.keys().map(|(pin, _)| pin.to_bytes()),
                &server,
            );
        }
        if !confirm(&prompt) {
            return Err(cancelled());
        }
        computer.accept_address(review)?;
        if same_list {
            screen::line("The server address was updated.");
            if !restarting {
                return Ok(());
            }
        }
    }

    let name = args.name.unwrap_or_else(|| {
        computer
            .joining()
            .filter(|(saved, _)| saved.same_server(&server))
            .map_or_else(computer_name, |(_, name)| name.clone())
    });
    if args.join {
        if computer
            .address()
            .is_some_and(|old| old.same_server(&server))
            && !continuing_join
            && !confirm(
                "This computer is already paired with this server. Create a new pairing? Type yes to continue. ",
            )
        {
            return Err(cancelled());
        }
        let offer = match computer.offer_computer(server, name).await {
            Err(Error::OtherPairing) => {
                screen::line("There is a saved pairing for another address or name.");
                return ask_to_forget(&mut computer);
            }
            result => result?,
        };
        screen::line("Enter this code on your connected computer.");
        screen::line(&offer.code);
        screen::line("Compare these words before adding this computer.");
        screen::line(&offer.words);
        let welcome = computer.wait_for_computer().await?;
        screen::line("Compare these words after adding this computer.");
        screen::line(welcome.words());
        if !confirm("Do the six words match? Type yes to connect this computer. ") {
            screen::line(&format!(
                "This computer did not accept the pairing. Remove {} on the computer that added it before you pair again.",
                welcome.name()
            ));
            return ask_to_forget(&mut computer);
        }
        computer.join_computer(welcome).await?;
        screen::line("This computer is paired.");
        checkpoint_cleanup(&mut computer);
        return Ok(());
    }

    let code = match code {
        Some(code) => code,
        None => {
            computer.check_start_mode(&server, &StartMode::First)?;
            start_code()?
        }
    };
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
    let draft = computer.prepare_start(server, name, mode, &code).await?;
    drop(code);
    drop(old);
    if draft.saved_history_preferred() {
        screen::line("Use --new-start to keep more of this computer's saved history.");
    }
    if !draft.source_complete() {
        screen::line("Some older session keys or device names are missing from the new list.");
    }
    let answers = check_words(&draft.words(), draft.positions(), |answers| {
        draft.matches(answers)
    })?;
    let checked = draft.check(answers.each_ref().map(|one| one.as_str()))?;
    drop(hidden);
    show_approval(first, checked.approval_words());
    computer.start(checked).await?;
    setup_done(first);
    checkpoint_cleanup(&mut computer);
    Ok(())
}

fn start_code() -> Result<StartCode> {
    let _hidden = Mode::hidden().map_err(Trouble::text)?;
    let text = secret("Enter the start code. ")?;
    StartCode::from_text(&text).map_err(Trouble::text)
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

fn checkpoint_cleanup(computer: &mut Computer) {
    if let Err(error) = computer.prune_checkpoints() {
        screen::error(&format!(
            "Could not clean up old checkpoints. {}",
            crate::sentence(&error.to_string())
        ));
    }
}

pub async fn members(machines: bool) -> Result<()> {
    let mut computer = Computer::find()?;
    let snapshot = if machines {
        computer.members_with_former().await?
    } else {
        computer.members().await?
    };
    let rows = if machines {
        &snapshot.machines
    } else {
        &snapshot.devices
    };
    if rows.is_empty() && (!machines || snapshot.former_machines.is_empty()) {
        screen::line(if machines {
            "No machines."
        } else {
            "No devices."
        });
    }
    for row in rows {
        show_member(row);
    }
    if machines && !snapshot.former_machines.is_empty() {
        screen::line("Former machines with copies");
        for row in &snapshot.former_machines {
            let adder = row.added_by.as_ref().map_or_else(
                || "who added it is unknown".into(),
                |name| format!("added by {name}"),
            );
            screen::line(&format!(
                "{} ({}) · out of the signed list · {adder}",
                row.name, row.id
            ));
        }
    }
    if !snapshot.keys_complete {
        screen::line("Some session keys or device names are missing.");
    }
    for record in &snapshot.recovery_uses {
        screen::line(&format!(
            "Someone used the recovery words to request access when the signed list was at version {}. If this was not you, run essorun new-words.",
            record.number
        ));
    }
    computer.mark_shown(&snapshot, machines)?;
    if machines {
        checkpoint_cleanup(&mut computer);
    }
    Ok(())
}

pub async fn forget_copies(name: &str) -> Result<()> {
    require_terminal()?;
    let machine = Computer::find()?.history_machine(name).await?;
    let review = machine
        .review_forgetting()
        .await
        .map_err(Trouble::Reading)?;
    if review.count() == 0 {
        screen::line("The server shows no copies for this machine.");
        return Ok(());
    }
    screen::line(&format!(
        "Forget {} session copies of {} on the server?",
        review.count(),
        machine.name()
    ));
    if !confirm("Type yes to continue. ") {
        return Err(cancelled());
    }
    let outcome = machine
        .forget_copies(review)
        .await
        .map_err(Trouble::Reading)?;
    screen::line(&format!(
        "The server confirmed deletion of {} session copies.",
        outcome.confirmed
    ));
    if outcome.not_attempted > 0 {
        screen::line(&format!(
            "Deletion was not requested for the remaining {} copies.",
            outcome.not_attempted
        ));
    }
    if let Some(problem) = outcome.problem {
        let session = problem.session;
        let why = crate::line::read_message(&problem.reason);
        let text = if matches!(problem.reason, essorun_client::Error::Uncertain(_)) {
            format!("The server did not confirm deletion of {session}. {why}")
        } else {
            format!("The server refused deletion of {session}. {why}")
        };
        return Err(Trouble::text(text));
    }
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
        screen::line("This result is for the saved add. The code from this command was not used.");
        return show_edit(&mut computer, &done);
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
    let done = computer.add(offer).await?;
    show_edit(&mut computer, &done)
}

pub async fn remove(name: &str) -> Result<()> {
    require_terminal()?;
    let mut computer = Computer::find()?;
    if let Some(done) = resume_edit(&mut computer, PendingEdit::Remove).await? {
        screen::line("This result is for the saved removal. No new removal was requested.");
        show_edit(&mut computer, &done)?;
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
    let words = if review.needs_words {
        screen::line("This device set the current recovery words. Save new ones to remove it.");
        Some(new_recovery()?)
    } else {
        None
    };
    let done = computer.remove(review, words).await?;
    show_edit(&mut computer, &done)?;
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
    checkpoint_cleanup(computer);
    Ok(())
}

pub async fn new_words() -> Result<()> {
    require_terminal()?;
    let mut computer = Computer::find()?;
    if let Some(done) = resume_edit(&mut computer, PendingEdit::NewWords).await? {
        return show_edit(&mut computer, &done);
    }
    computer.members().await?;
    let words = new_recovery()?;
    let done = computer.new_words(words).await?;
    show_edit(&mut computer, &done)
}

async fn resume_edit(computer: &mut Computer, kind: PendingEdit) -> Result<Option<EditOutcome>> {
    match computer.pending_edit() {
        None => Ok(None),
        Some((saved, target)) if saved == kind => {
            let target = target.cloned();
            match computer.check_edit(false).await {
                Ok(Some(done)) => return Ok(Some(done)),
                Ok(None) => {}
                Err(error) => {
                    show_saved_welcome(computer);
                    screen::line(&crate::sentence(&error.to_string()));
                    return ask_to_forget(computer);
                }
            }
            if let Some(target) = target {
                screen::line(&format!(
                    "There is a saved change for {target} from an earlier run."
                ));
            } else {
                screen::line("There is a saved change from an earlier run.");
            }
            if !confirm("Finish that change? Type yes to continue. ") {
                show_saved_welcome(computer);
                return ask_to_forget(computer);
            }
            match computer.check_edit(true).await {
                Ok(result) => Ok(result),
                Err(error) => {
                    show_saved_welcome(computer);
                    screen::line(&crate::sentence(&error.to_string()));
                    ask_to_forget(computer)
                }
            }
        }
        Some(_) => Err(Trouble::text(
            "Finish the saved change with the command that started it, or run essorun forget-pending",
        )),
    }
}

fn show_edit(computer: &mut Computer, outcome: &EditOutcome) -> Result<()> {
    match outcome {
        EditOutcome::Added { words } => {
            screen::line("Compare these words after adding the device.");
            screen::line(words);
            screen::line("Confirm the words on the device you added.");
        }
        EditOutcome::WelcomeUncertain {
            words,
            name,
            confirmed,
            error,
        } => {
            screen::line("If the other screen received a welcome, compare these words.");
            screen::line(words);
            match confirmed {
                Some(true) => screen::line(&format!("{name} has confirmed the signed list.")),
                Some(false) => screen::line(&format!(
                    "The server did not show that {name} confirmed this list."
                )),
                None => screen::line(&format!(
                    "Could not check whether {name} confirmed the signed list."
                )),
            }
            screen::line(&crate::sentence(&error.to_string()));
            screen::line(&format!(
                "If the other screen did not show these words, remove {name} before pairing again."
            ));
            if *confirmed != Some(true) {
                return Err(Trouble::text(
                    "Finish the saved add or run essorun forget-pending before making another change",
                ));
            }
        }
        EditOutcome::Removed { name } => screen::line(&format!("Removed {name}.")),
        EditOutcome::NewWords => screen::line("The new recovery words are in use."),
    }
    computer.acknowledge_edit(outcome)?;
    Ok(())
}

fn show_saved_welcome(computer: &Computer) {
    if let Some(words) = computer.pending_welcome_words() {
        screen::line("If the other screen received a welcome, compare these words.");
        screen::line(words);
    }
}

pub fn forget_pending() -> Result<()> {
    require_terminal()?;
    let mut computer = Computer::find()?;
    if let Some(address) = computer.address().cloned()
        && computer.confirming_join(&address)
    {
        screen::line(
            "This computer saved the pairing. Forgetting the confirmation does not change the signed list.",
        );
        if !confirm("Forget the saved confirmation? Type yes to continue. ") {
            return Err(cancelled());
        }
        computer.forget_join_confirmation(&address)?;
        screen::line("Forgot the saved confirmation on this computer.");
        return Ok(());
    }
    if computer.pending_operation().is_none() {
        screen::line("There is no saved operation.");
        return Ok(());
    }
    show_saved_welcome(&computer);
    if forget_after_review(&mut computer)? {
        Ok(())
    } else {
        Err(cancelled())
    }
}

fn ask_to_forget<T>(computer: &mut Computer) -> Result<T> {
    if forget_after_review(computer)? {
        return Err(Trouble::text("Run the command again when you are ready"));
    }
    Err(cancelled())
}

fn forget_after_review(computer: &mut Computer) -> Result<bool> {
    let Some(operation) = computer.pending_operation() else {
        return Ok(false);
    };
    screen::line(match operation {
        PendingOperation::Start => {
            "If the server saved this setup, only the recovery words from that setup get you back in after you forget it."
        }
        PendingOperation::Words => {
            "Check with the server to find out which recovery words are in use. Keep both sets until you know."
        }
        PendingOperation::Join | PendingOperation::Add => {
            "The device may already be in the signed list. Check the list on the computer that added it."
        }
        PendingOperation::Remove => {
            "The removal may already be in the signed list. Check the list on a connected computer."
        }
    });
    if !confirm("Forget this saved operation on this computer? Type yes to continue. ") {
        return Ok(false);
    }
    computer.forget_pending()?;
    screen::line("Forgot the saved operation on this computer.");
    Ok(true)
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

pub(crate) fn server_line(supplied: Option<ServerAddress>) -> Result<ServerAddress> {
    let address = match supplied {
        Some(address) => address,
        None => {
            require_terminal()?;
            let _hidden = Mode::hidden().map_err(Trouble::text)?;
            let line = secret("Paste the server line: ")?;
            let line = line.trim();
            let cleaned;
            let line = if let Some((endpoint, keys)) = line.split_once('/') {
                // Only the two checked codes may contain extra spaces. A host
                // or port could silently change if spaces were removed there.
                let mut joined = Zeroizing::new(String::with_capacity(line.len()));
                joined.push_str(endpoint);
                joined.push('/');
                joined.extend(keys.chars().filter(|c| !c.is_ascii_whitespace()));
                cleaned = joined;
                cleaned.as_str()
            } else {
                line
            };
            line.parse::<ServerAddress>().map_err(|error| {
                Trouble::text(format!(
                    "{} Paste the full server line on one line.",
                    crate::sentence(&error.to_string())
                ))
            })?
        }
    };
    address.require_keys().map_err(Trouble::text)?;
    Ok(address)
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
