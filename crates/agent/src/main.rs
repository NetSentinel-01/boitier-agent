mod mission;

use anyhow::{Context, Result};
use futures_util::{SinkExt, StreamExt};
use protocol::PROTOCOL_VERSION;
use protocol::command::ServerMessage;
use protocol::status::{AgentMessage, ErrorCode};
use tokio::signal::unix::{SignalKind, signal};
use tokio_tungstenite::tungstenite::Message;
use tracing::{info, warn};

use crate::mission::Mission;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt().with_target(false).init();
    info!(version = env!("CARGO_PKG_VERSION"), "agent démarré");

    // Provisoire : l'adresse viendra de /data/config/box.toml.
    let url = std::env::var("AGENT_SERVER_URL").context("variable AGENT_SERVER_URL absente")?;

    let (mut ws, _response) = tokio_tungstenite::connect_async(url.as_str())
        .await
        .with_context(|| format!("connexion à {url} impossible"))?;
    info!(%url, "connecté au serveur");

    let hello = AgentMessage::Hello {
        agent_version: env!("CARGO_PKG_VERSION").to_string(),
        protocol_version: PROTOCOL_VERSION,
    };
    ws.send(Message::text(serde_json::to_string(&hello)?))
        .await?;
    info!("hello envoyé");

    let mut mission = Mission::default();
    let mut sigterm = signal(SignalKind::terminate())?;

    loop {
        tokio::select! {
            // Un message arrive du serveur.
            msg = ws.next() => {
                let Some(msg) = msg else {
                    info!("connexion fermée par le serveur");
                    break;
                };
                match msg? {
                    Message::Text(text) => {
                        let reply = match serde_json::from_str::<ServerMessage>(&text) {
                            Ok(cmd) => {
                                info!(id = cmd.id, "commande reçue");
                                mission.handle(cmd.id, cmd.command)
                            }
                            Err(_) => {
                                // On ne journalise pas le contenu reçu : il n'est pas fiable.
                                warn!("message illisible ou commande inconnue");
                                AgentMessage::Error {
                                    id: None,
                                    code: ErrorCode::InvalidMessage,
                                    message: "message illisible ou commande inconnue".into(),
                                }
                            }
                        };
                        ws.send(Message::text(serde_json::to_string(&reply)?)).await?;
                    }
                    Message::Close(_) => {
                        info!("le serveur a fermé la connexion");
                        break;
                    }
                    _ => {}
                }
            }
            // Ctrl+C en dev.
            res = tokio::signal::ctrl_c() => {
                res?;
                info!("arrêt demandé, fermeture de la connexion");
                ws.close(None).await?;
                break;
            }
            // SIGTERM quand Docker ou systemd arrête l'agent.
            _ = sigterm.recv() => {
                info!("arrêt demandé, fermeture de la connexion");
                ws.close(None).await?;
                break;
            }
        }
    }

    Ok(())
}
