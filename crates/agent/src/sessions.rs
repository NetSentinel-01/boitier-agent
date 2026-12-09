use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use futures_util::{SinkExt, StreamExt};
use protocol::PROTOCOL_VERSION;
use protocol::command::ServerMessage;
use protocol::status::{AgentMessage, ErrorCode};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

use crate::mission::Mission;

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(30);

const SERVER_SILENCE_LIMIT: Duration = Duration::from_secs(90);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

pub enum SessionEnd {
    Shutdown,
    Disconnected,
}

pub async fn connect(url: &str) -> Result<Ws> {
    let (ws, _response) =
        tokio::time::timeout(CONNECT_TIMEOUT, tokio_tungstenite::connect_async(url))
            .await
            .context("délai de connexion dépassé")?
            .context("connexion refusée ou impossible")?;
    Ok(ws)
}

pub async fn run(
    ws: &mut Ws,
    mission: &mut Mission,
    shutdown: &CancellationToken,
) -> Result<SessionEnd> {
    send(
        ws,
        &AgentMessage::Hello {
            agent_version: env!("CARGO_PKG_VERSION").to_string(),
            protocol_version: PROTOCOL_VERSION,
        },
    )
    .await?;
    info!("hello envoyé");

    let mut heartbeat = tokio::time::interval(HEARTBEAT_INTERVAL);
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut last_heard = Instant::now();

    loop {
        tokio::select! {
            () = shutdown.cancelled() => {
                info!("arrêt demandé, fermeture de la connexion");
                let _ = ws.close(None).await;
                return Ok(SessionEnd::Shutdown);
            }

            _ = heartbeat.tick() => {
                if last_heard.elapsed() > SERVER_SILENCE_LIMIT {
                    warn!("aucune nouvelle du serveur, connexion jugée morte");
                    return Ok(SessionEnd::Disconnected);
                }
                send(ws, &AgentMessage::Heartbeat(mission.status())).await?;
                ws.send(Message::Ping(Vec::new().into())).await?;
            }


            msg = ws.next() => {
                let Some(msg) = msg else {
                    info!("connexion fermée par le serveur");
                    return Ok(SessionEnd::Disconnected);
                };
                last_heard = Instant::now();
                match msg? {
                    Message::Text(text) => {
                        let reply = match serde_json::from_str::<ServerMessage>(&text) {
                            Ok(cmd) => {
                                info!(id = cmd.id, "commande reçue");
                                mission.handle(cmd.id, cmd.command)
                            }
                            Err(_) => {
                                warn!("message illisible ou commande inconnue");
                                AgentMessage::Error {
                                    id: None,
                                    code: ErrorCode::InvalidMessage,
                                    message: "message illisible ou commande inconnue".into(),
                                }
                            }
                        };
                        send(ws, &reply).await?;
                    }
                    Message::Close(_) => {
                        info!("le serveur a fermé la connexion");
                        return Ok(SessionEnd::Disconnected);
                    }
                    _ => {}
                }
            }
        }
    }
}

async fn send(ws: &mut Ws, msg: &AgentMessage) -> Result<()> {
    ws.send(Message::text(serde_json::to_string(msg)?)).await?;
    Ok(())
}
