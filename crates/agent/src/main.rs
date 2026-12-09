mod mission;
mod sessions;

use std::time::Duration;

use anyhow::{Context, Result};
use tokio::signal::unix::{SignalKind, signal};
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

use crate::mission::Mission;
use crate::sessions::SessionEnd;

/// Premier délai avant de retenter une connexion.
const RETRY_MIN: Duration = Duration::from_secs(1);
/// Délai maximal entre deux tentatives.
const RETRY_MAX: Duration = Duration::from_secs(60);

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt().with_target(false).init();
    info!(version = env!("CARGO_PKG_VERSION"), "agent démarré");

    // Provisoire : l'adresse viendra de /data/config/box.toml.
    let url = std::env::var("AGENT_SERVER_URL").context("variable AGENT_SERVER_URL absente")?;

    // Un seul jeton d'arrêt pour tout l'agent : quand il est annulé,
    // chaque partie (session, attente de reconnexion, plus tard la capture)
    // s'arrête proprement.
    let shutdown = CancellationToken::new();
    spawn_signal_listener(shutdown.clone())?;

    // La mission vit ici, en dehors des connexions : une coupure réseau
    // ne la perd pas.
    let mut mission = Mission::default();
    let mut retry_delay = RETRY_MIN;

    loop {
        match sessions::connect(&url).await {
            Ok(mut ws) => {
                info!(%url, "connecté au serveur");
                retry_delay = RETRY_MIN;
                match sessions::run(&mut ws, &mut mission, &shutdown).await {
                    Ok(SessionEnd::Shutdown) => break,
                    Ok(SessionEnd::Disconnected) => warn!("connexion perdue"),
                    Err(e) => warn!("connexion interrompue : {e:#}"),
                }
            }
            Err(e) => warn!("connexion impossible : {e:#}"),
        }

        info!(
            delay_secs = retry_delay.as_secs(),
            "nouvelle tentative bientôt"
        );
        tokio::select! {
            () = tokio::time::sleep(retry_delay) => {}
            () = shutdown.cancelled() => break,
        }
        retry_delay = next_delay(retry_delay);
    }

    info!("agent arrêté");
    Ok(())
}

/// Délai suivant : on double, sans dépasser `RETRY_MAX`.
fn next_delay(current: Duration) -> Duration {
    (current * 2).min(RETRY_MAX)
}

/// Annule `shutdown` à la réception de Ctrl+C ou SIGTERM.
fn spawn_signal_listener(shutdown: CancellationToken) -> Result<()> {
    let mut sigterm = signal(SignalKind::terminate())?;
    tokio::spawn(async move {
        tokio::select! {
            res = tokio::signal::ctrl_c() => {
                if let Err(e) = res {
                    warn!(error = %e, "impossible d'écouter Ctrl+C");
                    // On reste à l'écoute de SIGTERM.
                    sigterm.recv().await;
                }
            }
            _ = sigterm.recv() => {}
        }
        info!("arrêt demandé");
        shutdown.cancel();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn le_delai_double_puis_plafonne() {
        let mut d = RETRY_MIN;
        let mut seen = vec![d.as_secs()];
        for _ in 0..8 {
            d = next_delay(d);
            seen.push(d.as_secs());
        }
        assert_eq!(seen, vec![1, 2, 4, 8, 16, 32, 60, 60, 60]);
    }
}
