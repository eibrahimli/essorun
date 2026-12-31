use essorun_connection::{Client, Fields, Frame, Kind, Problem, login};
use essorun_core::{
    address::ServerAddress,
    keys::SigningKey,
    members::{ServerState, ServerView},
};

use super::Error;

const MEMBERS_BYTES: usize = 32 * 1024 * 1024;

#[cfg(test)]
tokio::task_local! { pub(super) static TEST_RELAY: std::net::SocketAddr; }
#[cfg(test)]
tokio::task_local! { pub(super) static TEST_LOOKUP: Option<std::net::SocketAddr>; }

pub(super) async fn connect(
    address: &ServerAddress,
    signing: &SigningKey,
) -> Result<Client, Error> {
    async {
        #[cfg(test)]
        if let Some((name, _)) = address.host_name()
            && let Ok(answer) = TEST_LOOKUP.try_with(|answer| *answer)
        {
            let (pin, door) = address.require_keys()?;
            return match answer {
                Some(socket) => {
                    Client::connect(
                        ServerAddress::from(socket).with_keys(*pin, door.clone()),
                        signing,
                    )
                    .await
                }
                None => Err(essorun_connection::Error::Lookup { name: name.into() }),
            };
        }
        #[cfg(test)]
        if let Ok(relay) = TEST_RELAY.try_with(|relay| *relay) {
            return Client::connect_through(address, relay, signing).await;
        }
        Client::connect(address, signing).await
    }
    .await
    .map_err(|error| match error {
        essorun_connection::Error::Io(_) | essorun_connection::Error::Timeout => {
            Error::Offline(error)
        }
        error => error.into(),
    })
}

pub(super) async fn ask(client: &mut Client, frame: Frame, want: Kind) -> Result<Vec<u8>, Error> {
    reply(client.ask(frame).await?, want)
}

/// For a mutation, a broken connection or an unrecognised reply cannot settle
/// whether the server did the work.
pub(super) async fn write(client: &mut Client, frame: Frame) -> Result<(), Error> {
    let reply = client
        .ask(frame)
        .await
        .map_err(|e| Error::Uncertain(Box::new(e.into())))?;
    match self::reply(reply, Kind::Ok) {
        Ok(body) if body.is_empty() => Ok(()),
        Err(Error::Server(problem)) => Err(Error::Server(problem)),
        _ => Err(Error::Uncertain(Box::new(Error::Protocol))),
    }
}

fn reply(frame: Frame, want: Kind) -> Result<Vec<u8>, Error> {
    match (frame.kind, frame.body.as_slice()) {
        (Kind::Error, [problem]) => Err(Error::Server(Problem::try_from(*problem)?)),
        (kind, _) if kind == want => Ok(frame.body),
        _ => Err(Error::Protocol),
    }
}

pub(super) async fn begin(client: &mut Client, first: bool) -> Result<(), Error> {
    match ask(
        client,
        Frame::new(Kind::BeginStart, vec![u8::from(!first)]),
        Kind::Ok,
    )
    .await
    {
        Ok(body) if body.is_empty() => Ok(()),
        Err(Error::Server(Problem::Forbidden)) => Err(Error::ApprovalNeeded { first }),
        Ok(_) => Err(Error::Protocol),
        Err(error) => Err(error),
    }
}

pub(super) async fn prove_start(
    client: &mut Client,
    code: &essorun_core::pairing::StartCode,
    first: bool,
) -> Result<(), Error> {
    let frame = client.start_proof(code);
    match ask(client, frame, Kind::Ok).await {
        Ok(body) if body.is_empty() => Ok(()),
        Err(Error::Server(Problem::Forbidden)) => Err(Error::ApprovalNeeded { first }),
        Ok(_) => Err(Error::Protocol),
        Err(error) => Err(error),
    }
}

pub(super) fn approval_words(change: &essorun_core::members::Change) -> String {
    login::approval_words(change.link().to_bytes())
}

#[derive(Default)]
pub(super) struct Links {
    links: Vec<Vec<u8>>,
    letter: Vec<u8>,
    copy: Vec<u8>,
    uses: Vec<Vec<u8>>,
}

impl Links {
    pub fn view(&self) -> ServerView<'_> {
        ServerView {
            links: self.links.iter().map(Vec::as_slice).collect(),
            letter: (!self.letter.is_empty()).then_some(&self.letter),
            copy: (!self.copy.is_empty()).then_some(&self.copy),
            let_ins: self.uses.iter().map(Vec::as_slice).collect(),
        }
    }

    pub async fn read(client: &mut Client, mut after: u64) -> Result<Self, Error> {
        let mut all = Self::default();
        let mut left = MEMBERS_BYTES;
        loop {
            let bytes = ask(
                client,
                Frame::new(Kind::Links, after.to_be_bytes().into()),
                Kind::Data,
            )
            .await?;
            left = left.checked_sub(bytes.len()).ok_or(Error::Protocol)?;
            let mut fields = Fields::new(&bytes);
            let more = more(&mut fields)?;
            let letter = fields.part()?;
            let copy = fields.part()?;
            let records = fields.part()?;
            let before = all.links.len();
            while !fields.rest().is_empty() {
                let link = fields.part()?;
                if link.is_empty() {
                    return Err(Error::Protocol);
                }
                all.links.push(link.to_vec());
            }
            let count = all.links.len() - before;
            if count == 0 {
                return Err(Error::Protocol);
            }
            if !more {
                all.letter = letter.to_vec();
                all.copy = copy.to_vec();
                let mut records = Fields::new(records);
                while !records.rest().is_empty() {
                    all.uses.push(records.part()?.to_vec());
                }
                return Ok(all);
            }
            if !letter.is_empty() || !copy.is_empty() || !records.is_empty() {
                return Err(Error::Protocol);
            }
            after = after.checked_add(count as u64).ok_or(Error::Protocol)?;
        }
    }
}

pub(super) async fn words_state(client: &mut Client) -> Result<ServerState, Error> {
    let mut saved = Vec::new();
    loop {
        let bytes = ask(
            client,
            Frame::new(Kind::WordsState, (saved.len() as u64).to_be_bytes().into()),
            Kind::Data,
        )
        .await?;
        let mut page = Fields::new(&bytes);
        let more = more(&mut page)?;
        if page.rest().is_empty() || saved.len() + page.rest().len() > MEMBERS_BYTES {
            return Err(Error::Protocol);
        }
        saved.extend_from_slice(page.rest());
        if !more {
            return Ok(ServerState::from_bytes(&saved)?);
        }
    }
}

fn more(fields: &mut Fields<'_>) -> Result<bool, Error> {
    match fields.array::<1>()? {
        [0] => Ok(false),
        [1] => Ok(true),
        _ => Err(Error::Protocol),
    }
}
