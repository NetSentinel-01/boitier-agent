use std::time::Instant;

use protocol::command::{MissionConfig, ServerCommand};
use protocol::status::{AgentMessage, AgentStatus, ErrorCode, MissionState};

pub struct Mission {
    state: MissionState,
    config: Option<MissionConfig>,
    started_at: Option<Instant>,
    final_duration_secs: Option<u64>,
}

impl Default for Mission {
    fn default() -> Self {
        Self {
            state: MissionState::Idle,
            config: None,
            started_at: None,
            final_duration_secs: None,
        }
    }
}

impl Mission {
    pub fn handle(&mut self, id: u64, command: ServerCommand) -> AgentMessage {
        match command {
            ServerCommand::Config(config) => self.configure(id, config),
            ServerCommand::Start {} => self.start(id),
            ServerCommand::Finish {} => self.finish(id),
            ServerCommand::Status {} => AgentMessage::Heartbeat(self.status()),
        }
    }

    pub fn status(&self) -> AgentStatus {
        let mission_duration_secs = match self.state {
            MissionState::Running => self.started_at.map(|t| t.elapsed().as_secs()),
            MissionState::Finished => self.final_duration_secs,
            _ => None,
        };
        AgentStatus {
            state: self.state,
            mission_id: self.config.as_ref().map(|c| c.mission_id.clone()),
            mission_duration_secs,
            packets_per_sec: 0,
            span_traffic_detected: false,
            packets_dropped: 0,
            disk_free_bytes: 0,
            pcap_active: false,
            segments_written: 0,
        }
    }

    fn configure(&mut self, id: u64, config: MissionConfig) -> AgentMessage {
        if self.state == MissionState::Running {
            return error(
                id,
                ErrorCode::InvalidState,
                "mission en cours, configuration refusée",
            );
        }
        if let Err(e) = config.validate() {
            return error(id, ErrorCode::InvalidConfig, &e.to_string());
        }
        self.config = Some(config);
        self.state = MissionState::Configured;
        self.started_at = None;
        self.final_duration_secs = None;
        AgentMessage::Ack { id }
    }

    fn start(&mut self, id: u64) -> AgentMessage {
        match self.state {
            MissionState::Configured => {
                self.state = MissionState::Running;
                self.started_at = Some(Instant::now());
                AgentMessage::Ack { id }
            }
            MissionState::Running => error(id, ErrorCode::InvalidState, "mission déjà en cours"),
            _ => error(
                id,
                ErrorCode::InvalidState,
                "aucune configuration en attente",
            ),
        }
    }

    fn finish(&mut self, id: u64) -> AgentMessage {
        if self.state != MissionState::Running {
            return error(id, ErrorCode::InvalidState, "aucune mission en cours");
        }
        self.final_duration_secs = self.started_at.map(|t| t.elapsed().as_secs());
        self.state = MissionState::Finished;
        AgentMessage::Ack { id }
    }
}

fn error(id: u64, code: ErrorCode, message: &str) -> AgentMessage {
    AgentMessage::Error {
        id: Some(id),
        code,
        message: message.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> MissionConfig {
        MissionConfig {
            mission_id: "m-01".into(),
            interface: "eth0".into(),
            bpf_filter: None,
            pcap_enabled: false,
            pcap_snaplen: 128,
            segment_interval_secs: 600,
        }
    }

    /// Vérifie qu'une réponse est une erreur avec le code attendu.
    fn assert_error(reply: AgentMessage, expected: ErrorCode) {
        match reply {
            AgentMessage::Error { code, .. } => assert_eq!(code, expected),
            other => panic!("erreur {expected:?} attendue, reçu {other:?}"),
        }
    }

    #[test]
    fn deroulement_normal() {
        let mut m = Mission::default();
        assert_eq!(
            m.handle(1, ServerCommand::Config(config())),
            AgentMessage::Ack { id: 1 }
        );
        assert_eq!(m.status().state, MissionState::Configured);
        assert_eq!(m.status().mission_id.as_deref(), Some("m-01"));

        assert_eq!(
            m.handle(2, ServerCommand::Start {}),
            AgentMessage::Ack { id: 2 }
        );
        assert_eq!(m.status().state, MissionState::Running);
        assert!(m.status().mission_duration_secs.is_some());

        assert_eq!(
            m.handle(3, ServerCommand::Finish {}),
            AgentMessage::Ack { id: 3 }
        );
        assert_eq!(m.status().state, MissionState::Finished);
    }

    #[test]
    fn start_sans_config_refuse() {
        let mut m = Mission::default();
        assert_error(
            m.handle(1, ServerCommand::Start {}),
            ErrorCode::InvalidState,
        );
        assert_eq!(m.status().state, MissionState::Idle);
    }

    #[test]
    fn double_start_refuse() {
        let mut m = Mission::default();
        m.handle(1, ServerCommand::Config(config()));
        m.handle(2, ServerCommand::Start {});
        assert_error(
            m.handle(3, ServerCommand::Start {}),
            ErrorCode::InvalidState,
        );
    }

    #[test]
    fn config_pendant_la_mission_refusee() {
        let mut m = Mission::default();
        m.handle(1, ServerCommand::Config(config()));
        m.handle(2, ServerCommand::Start {});
        assert_error(
            m.handle(3, ServerCommand::Config(config())),
            ErrorCode::InvalidState,
        );
        assert_eq!(m.status().state, MissionState::Running);
    }

    #[test]
    fn config_invalide_refusee_sans_changer_l_etat() {
        let mut m = Mission::default();
        let bad = MissionConfig {
            pcap_snaplen: 1500,
            ..config()
        };
        assert_error(
            m.handle(1, ServerCommand::Config(bad)),
            ErrorCode::InvalidConfig,
        );
        assert_eq!(m.status().state, MissionState::Idle);
        assert_eq!(m.status().mission_id, None);
    }

    #[test]
    fn finish_sans_mission_refuse() {
        let mut m = Mission::default();
        assert_error(
            m.handle(1, ServerCommand::Finish {}),
            ErrorCode::InvalidState,
        );
    }

    #[test]
    fn nouvelle_mission_apres_la_fin() {
        let mut m = Mission::default();
        m.handle(1, ServerCommand::Config(config()));
        m.handle(2, ServerCommand::Start {});
        m.handle(3, ServerCommand::Finish {});
        // Pas de redémarrage direct : il faut une nouvelle configuration.
        assert_error(
            m.handle(4, ServerCommand::Start {}),
            ErrorCode::InvalidState,
        );
        assert_eq!(
            m.handle(5, ServerCommand::Config(config())),
            AgentMessage::Ack { id: 5 }
        );
        assert_eq!(m.status().state, MissionState::Configured);
    }

    #[test]
    fn status_renvoie_un_heartbeat() {
        let mut m = Mission::default();
        let reply = m.handle(1, ServerCommand::Status {});
        assert!(matches!(
            reply,
            AgentMessage::Heartbeat(AgentStatus {
                state: MissionState::Idle,
                ..
            })
        ));
    }
}
