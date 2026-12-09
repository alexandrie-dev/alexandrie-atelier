use serde::Serialize;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard},
};
use tokio::sync::{Semaphore, mpsc, oneshot};

use super::{
    Result, random,
    transport::{self, Frame},
};

#[derive(Serialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Event {
    Open {
        connection: String,
    },
    Frame {
        connection: String,
        sequence: u32,
        text: String,
    },
    Close {
        connection: String,
    },
}

type Receiver = Arc<dyn Fn(Event) -> Result<()> + Send + Sync>;

struct Connection {
    outgoing: mpsc::Sender<Frame>,
    sequence: u32,
    processing: Option<oneshot::Sender<()>>,
}

#[derive(Default)]
struct State {
    receiver: Option<Receiver>,
    connections: HashMap<String, Connection>,
}

pub struct Relay {
    state: Mutex<State>,
    budget: Arc<Semaphore>,
}

impl Default for Relay {
    fn default() -> Self {
        Self {
            state: Mutex::default(),
            budget: Arc::new(Semaphore::new(24 * 1024 * 1024)),
        }
    }
}

impl Relay {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }

    pub fn attach(&self, receiver: Receiver) {
        let mut state = self.state();
        state.connections.clear();
        state.receiver = Some(receiver);
    }

    pub fn attached(&self) -> bool {
        self.state().receiver.is_some()
    }

    pub fn open(self: &Arc<Self>) -> Result<(ConnectionGuard, mpsc::Receiver<Frame>)> {
        let id = hoh_protocol::approval::hex(&random::<16>()?);
        let (outgoing, incoming) = mpsc::channel(24);
        let mut state = self.state();
        let receive = state
            .receiver
            .as_ref()
            .ok_or("Atelier's local window is unavailable.")?;
        receive(Event::Open {
            connection: id.clone(),
        })?;
        state.connections.insert(
            id.clone(),
            Connection {
                outgoing,
                sequence: 0,
                processing: None,
            },
        );
        Ok((
            ConnectionGuard {
                id,
                relay: self.clone(),
            },
            incoming,
        ))
    }

    pub fn send(&self, id: &str, text: String) -> Result<()> {
        let mut state = self.state();
        let connection = state
            .connections
            .get(id)
            .ok_or("Atelier LAN connection closed.")?;
        if let Err(error) = transport::queue(
            &connection.outgoing,
            &self.budget,
            text,
            transport::MAX_HOST_FRAME,
        ) {
            Self::close(&mut state, id);
            return Err(error);
        }
        Ok(())
    }

    pub fn processed(&self, id: &str, sequence: u32) {
        if let Some(connection) = self.state().connections.get_mut(id)
            && connection.sequence == sequence
            && let Some(processed) = connection.processing.take()
        {
            let _ = processed.send(());
        }
    }

    pub fn drop_connection(&self, id: &str) {
        Self::close(&mut self.state(), id);
    }

    fn close(state: &mut State, id: &str) {
        if state.connections.remove(id).is_some()
            && let Some(receive) = &state.receiver
        {
            let _ = receive(Event::Close {
                connection: id.into(),
            });
        }
    }

    pub fn receive(&self, id: &str, text: String) -> Result<oneshot::Receiver<()>> {
        let mut state = self.state();
        let connection = state
            .connections
            .get_mut(id)
            .ok_or("Atelier LAN connection closed.")?;
        connection.sequence = connection
            .sequence
            .checked_add(1)
            .ok_or("LAN message counter exhausted.")?;
        let (processed, waiting) = oneshot::channel();
        connection.processing = Some(processed);
        let event = Event::Frame {
            connection: id.into(),
            sequence: connection.sequence,
            text,
        };
        state
            .receiver
            .as_ref()
            .ok_or("Atelier's local window is unavailable.")?(event)?;
        Ok(waiting)
    }
}

pub struct ConnectionGuard {
    pub id: String,
    relay: Arc<Relay>,
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.relay.drop_connection(&self.id);
    }
}
