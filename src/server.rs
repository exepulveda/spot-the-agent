//! Accepts connections and carries messages between them and the engine.

use std::io;
use std::sync::Arc;

use futures::{SinkExt, StreamExt};
use tokio::net::tcp::OwnedWriteHalf;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use tokio::time::timeout;
use tokio_util::codec::{FramedRead, FramedWrite, LinesCodec};

use crate::engine::{Engine, Event};
use crate::protocol::{ClientMsg, ServerMsg};
use crate::settings::{Settings, seconds};

/// Runs the engine to the end of the game while serving connections.
pub async fn serve(
    listener: TcpListener,
    engine: Engine,
    events: mpsc::Sender<Event>,
    settings: Arc<Settings>,
) -> crate::engine::Record {
    let mut connections = JoinSet::new();
    let game = engine.run();
    tokio::pin!(game);
    let record = loop {
        tokio::select! {
            record = &mut game => break record,
            Ok((stream, _)) = listener.accept() => {
                let (events, settings) = (events.clone(), Arc::clone(&settings));
                connections.spawn(async move {
                    // One player's broken connection is not the game's problem:
                    // the engine hears about it as `Event::Gone`.
                    let _ = serve_connection(stream, events, &settings).await;
                });
            }
        }
    };
    // The engine has dropped its senders, so each connection ends once the
    // final score is written. Clients that don't read are cut off.
    drop(events);
    let _ = timeout(seconds(settings.network.handshake_seconds), async {
        while connections.join_next().await.is_some() {}
    })
    .await;
    record
}

async fn serve_connection(
    stream: TcpStream,
    events: mpsc::Sender<Event>,
    settings: &Settings,
) -> io::Result<()> {
    let network = &settings.network;
    let (read, write) = stream.into_split();
    let codec = LinesCodec::new_with_max_length(network.max_line_bytes);
    let mut lines = FramedRead::new(read, codec);

    let first = timeout(seconds(network.handshake_seconds), lines.next()).await;
    let Ok(Some(Ok(first))) = first else {
        return Ok(());
    };
    let Ok(ClientMsg::Hello {
        lobby_code,
        name,
        seat_code,
    }) = serde_json::from_str(&first)
    else {
        return Ok(());
    };

    let (out, outbox) = mpsc::channel(network.outbound_queue);
    let (reply, admitted) = oneshot::channel();
    let hello = Event::Hello {
        lobby_code,
        name,
        seat_code,
        out,
        reply,
    };
    if events.send(hello).await.is_err() {
        return Ok(());
    }
    let writer = write_all(write, outbox);
    tokio::pin!(writer);
    let Ok(Some(link)) = admitted.await else {
        // Delivers the refusal, then closes.
        return writer.await;
    };

    let result = loop {
        tokio::select! {
            // Ends when the engine lets go of this connection.
            result = &mut writer => break result,
            line = lines.next() => {
                let Some(Ok(line)) = line else { break Ok(()) };
                let Ok(msg) = serde_json::from_str(&line) else { break Ok(()) };
                if events.send(Event::Message { link, msg }).await.is_err() {
                    break writer.await;
                }
            }
        }
    };
    let _ = events.send(Event::Gone { link }).await;
    result
}

async fn write_all(write: OwnedWriteHalf, mut outbox: mpsc::Receiver<ServerMsg>) -> io::Result<()> {
    let mut lines = FramedWrite::new(write, LinesCodec::new());
    while let Some(msg) = outbox.recv().await {
        let line = serde_json::to_string(&msg)?;
        lines.send(line).await.map_err(io::Error::other)?;
    }
    Ok(())
}
