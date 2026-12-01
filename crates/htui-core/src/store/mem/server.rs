//! `impl ServerStore for MemStore` (MOD-47 M1).

use chrono::{DateTime, Utc};
use serde_json::json;

use crate::model::{
    AuthenticatedWorker, BoxId, BoxKind, BoxRow, EnrolWorkerRequest, EnrolledProbeReport,
    EnrolledWorker, EnrolmentTokenId, EnrolmentTokenRecord, Executor, LiveTicketRedeemed,
    NewEnrolmentToken, OsFamily, RunId, StepId, Target, TargetId, TargetKind, TargetProbe,
    TargetProbeOutcome, WorkerCredentialId, box_target_names, enrolment_token_consumed,
    enrolment_token_expired, enrolment_token_invalid, enrolment_token_revoked, invalid_sha256_hash,
    is_sha256_hex, validate_enrol_request,
};
use crate::store::error::{Result, StoreError};
use crate::store::server::{
    box_scope_mismatch, no_active_worker_credential, worker_revoked_probe_error,
};
use crate::store::traits::references_no_row;
use crate::store::{MemStore, ServerStore};

use super::State;

/// In-memory row mirroring `worker_credential`.
#[derive(Debug, Clone)]
pub(super) struct StoredCredential {
    pub(super) id: WorkerCredentialId,
    pub(super) box_id: BoxId,
    pub(super) target_id: TargetId,
    pub(super) key_hash: String,
    pub(super) created_at: DateTime<Utc>,
    pub(super) last_used_at: Option<DateTime<Utc>>,
    pub(super) revoked_at: Option<DateTime<Utc>>,
}

impl ServerStore for MemStore {
    async fn create_enrolment_token(&self, new: NewEnrolmentToken) -> Result<EnrolmentTokenRecord> {
        if !is_sha256_hex(&new.token_hash) {
            return Err(StoreError::Constraint(invalid_sha256_hash().to_owned()));
        }
        let now = self.now();
        self.write(|state| state.create_enrolment_token(new, now))
    }

    async fn list_enrolment_tokens(&self) -> Result<Vec<EnrolmentTokenRecord>> {
        Ok(self.read(State::list_enrolment_tokens))
    }

    async fn revoke_enrolment_token(&self, id: EnrolmentTokenId) -> Result<bool> {
        let now = self.now();
        self.write(|state| state.revoke_enrolment_token(id, now))
    }

    async fn redeem_enrolment_token(&self, req: EnrolWorkerRequest) -> Result<EnrolledWorker> {
        let now = self.now();
        self.write(|state| state.redeem_enrolment_token(req, now))
    }

    async fn authenticate_worker(
        &self,
        worker_key_hash: &str,
    ) -> Result<Option<AuthenticatedWorker>> {
        if !is_sha256_hex(worker_key_hash) {
            return Err(StoreError::Constraint(invalid_sha256_hash().to_owned()));
        }
        let now = self.now();
        Ok(self.write(|state| state.authenticate_worker(worker_key_hash, now)))
    }

    async fn redeem_live_ticket(&self, ticket_hash: &str) -> Result<Option<LiveTicketRedeemed>> {
        if !is_sha256_hex(ticket_hash) {
            return Err(StoreError::Constraint(invalid_sha256_hash().to_owned()));
        }
        let now = self.now();
        Ok(self.write(|state| state.redeem_live_ticket(ticket_hash, now)))
    }

    async fn list_enrolled_workers(&self) -> Result<Vec<EnrolledWorker>> {
        Ok(self.read(State::list_enrolled_workers))
    }

    async fn revoke_worker_credential(&self, id: WorkerCredentialId) -> Result<bool> {
        let now = self.now();
        self.write(|state| state.revoke_worker_credential(id, now))
    }

    async fn revoke_box_credentials(&self, box_id: BoxId) -> Result<u64> {
        let now = self.now();
        Ok(self.write(|state| state.revoke_box_credentials(box_id, now)))
    }

    async fn is_credential_active(&self, id: WorkerCredentialId) -> Result<bool> {
        Ok(self.read(|state| {
            state
                .worker_credentials
                .get(&id)
                .is_some_and(|cred| cred.revoked_at.is_none())
        }))
    }

    async fn touch_enrolled_box(&self, box_id: BoxId, role: &Executor) -> Result<bool> {
        Ok(Self::touch_box(self, box_id, role))
    }

    async fn step_run(&self, step: StepId) -> Result<Option<RunId>> {
        Ok(self.read(|state| state.steps.get(&step).map(|row| row.run_id)))
    }

    async fn apply_enrolled_probe(
        &self,
        box_id: BoxId,
        report: &EnrolledProbeReport,
    ) -> Result<Target> {
        let now = self.now();
        self.write(|state| state.apply_enrolled_probe(box_id, report, now))
    }
}

impl State {
    fn create_enrolment_token(
        &mut self,
        new: NewEnrolmentToken,
        now: DateTime<Utc>,
    ) -> Result<EnrolmentTokenRecord> {
        if !self.users.contains_key(&new.created_by) {
            return Err(StoreError::Constraint(references_no_row(
                "created_by",
                new.created_by,
                "app_user",
            )));
        }
        if self.enrolment_tokens.contains_key(&new.id)
            || self
                .enrolment_tokens
                .values()
                .any(|(hash, _)| hash == &new.token_hash)
        {
            return Err(StoreError::Constraint(
                "enrolment_token id or token_hash already exists".to_owned(),
            ));
        }
        let record = EnrolmentTokenRecord {
            id: new.id,
            label: new.label,
            expires_at: new.expires_at,
            consumed_at: None,
            consumed_by_box_id: None,
            revoked_at: None,
            created_by: new.created_by,
            created_at: now,
        };
        self.enrolment_tokens
            .insert(record.id, (new.token_hash, record.clone()));
        Ok(record)
    }

    fn list_enrolment_tokens(&self) -> Vec<EnrolmentTokenRecord> {
        let mut out: Vec<EnrolmentTokenRecord> = self
            .enrolment_tokens
            .values()
            .map(|(_, record)| record.clone())
            .collect();
        out.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| b.id.cmp(&a.id))
        });
        out
    }

    fn revoke_enrolment_token(&mut self, id: EnrolmentTokenId, now: DateTime<Utc>) -> Result<bool> {
        let Some((_, record)) = self.enrolment_tokens.get_mut(&id) else {
            return Err(StoreError::NotFound {
                entity: "enrolment_token",
                id: id.to_string(),
            });
        };
        if record.consumed_at.is_some() || record.revoked_at.is_some() {
            return Ok(false);
        }
        record.revoked_at = Some(now);
        Ok(true)
    }

    fn redeem_enrolment_token(
        &mut self,
        req: EnrolWorkerRequest,
        now: DateTime<Utc>,
    ) -> Result<EnrolledWorker> {
        let hostname =
            validate_enrol_request(&req).map_err(|msg| StoreError::Constraint(msg.to_owned()))?;

        let Some(token_id) = self
            .enrolment_tokens
            .iter()
            .find_map(|(id, (hash, _))| (hash == &req.token_hash).then_some(*id))
        else {
            return Err(StoreError::Constraint(enrolment_token_invalid().to_owned()));
        };

        let user_id = {
            let (_, token) = &self.enrolment_tokens[&token_id];
            if token.revoked_at.is_some() {
                return Err(StoreError::Constraint(enrolment_token_revoked().to_owned()));
            }
            if token.consumed_at.is_some() {
                return Err(StoreError::Constraint(
                    enrolment_token_consumed().to_owned(),
                ));
            }
            if token.expires_at <= now {
                return Err(StoreError::Constraint(enrolment_token_expired().to_owned()));
            }
            token.created_by
        };

        if self
            .worker_credentials
            .values()
            .any(|c| c.key_hash == req.worker_key_hash)
        {
            return Err(StoreError::Constraint(
                "worker credential key_hash already exists".to_owned(),
            ));
        }

        let box_id = BoxId::new();
        let box_row = BoxRow {
            id: box_id,
            user_id,
            hostname: hostname.clone(),
            os_family: Some(req.os_family),
            os_version: req.os_version,
            arch: req.arch,
            cpu: req.cpu,
            ram_mb: req.ram_mb,
            gpu_present: req.gpu_present,
            gpu_vendor: req.gpu_vendor,
            htui_version: req.htui_version.clone(),
            probed_tags: Vec::new(),
            declared_tags: Vec::new(),
            quirks: String::new(),
            settings: json!({ "executor": "worker" }),
            registered_at: now,
            last_seen_at: now,
            last_probed_at: None,
            updated_at: now,
            edit_version: 0,
            kind: BoxKind::Machine,
            parent_box_id: None,
        };

        let base = req
            .target_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&hostname);
        let [plain, suffixed] = box_target_names(base, box_id);
        let target_name = if self.target_name_held(&plain, None) {
            suffixed
        } else {
            plain
        };
        if self.target_name_held(&target_name, None) {
            return Err(StoreError::Constraint(format!(
                "target name `{target_name}` is already held"
            )));
        }

        let target_id = TargetId::new();
        let target = Target {
            id: target_id,
            name: target_name.clone(),
            kind: TargetKind::Enrolled,
            locator: json!({}),
            box_id: Some(box_id),
            probed_at: None,
            probed_by: None,
            probe_error: None,
            image_digest: None,
            retired_at: None,
            created_at: now,
            updated_at: now,
        };

        let credential_id = WorkerCredentialId::new();
        let cred = StoredCredential {
            id: credential_id,
            box_id,
            target_id,
            key_hash: req.worker_key_hash,
            created_at: now,
            last_used_at: None,
            revoked_at: None,
        };

        self.boxes.insert(box_id, box_row);
        self.targets.insert(target_id, target);
        self.worker_credentials.insert(credential_id, cred);
        if let Some((_, token)) = self.enrolment_tokens.get_mut(&token_id) {
            token.consumed_at = Some(now);
            token.consumed_by_box_id = Some(box_id);
        }

        Ok(EnrolledWorker {
            box_id,
            target_id,
            target_name,
            credential_id,
            hostname,
            os_family: req.os_family,
            htui_version: req.htui_version,
            enrolled_at: now,
            last_used_at: None,
            revoked_at: None,
        })
    }

    fn authenticate_worker(
        &mut self,
        worker_key_hash: &str,
        now: DateTime<Utc>,
    ) -> Option<AuthenticatedWorker> {
        let mut matched: Option<(WorkerCredentialId, BoxId)> = None;
        for (&id, cred) in &mut self.worker_credentials {
            if cred.key_hash == worker_key_hash && cred.revoked_at.is_none() {
                cred.last_used_at = Some(now);
                matched = Some((id, cred.box_id));
                break;
            }
        }
        let (credential_id, box_id) = matched?;
        let bx = self.boxes.get_mut(&box_id)?;
        bx.last_seen_at = now;
        Some(AuthenticatedWorker {
            credential_id,
            box_id,
            user_id: bx.user_id,
            hostname: bx.hostname.clone(),
        })
    }

    fn list_enrolled_workers(&self) -> Vec<EnrolledWorker> {
        let mut out: Vec<EnrolledWorker> = self
            .worker_credentials
            .values()
            .filter_map(|cred| {
                let bx = self.boxes.get(&cred.box_id)?;
                let tgt = self.targets.get(&cred.target_id)?;
                Some(EnrolledWorker {
                    box_id: cred.box_id,
                    target_id: cred.target_id,
                    target_name: tgt.name.clone(),
                    credential_id: cred.id,
                    hostname: bx.hostname.clone(),
                    os_family: bx.os_family.unwrap_or(OsFamily::Linux),
                    htui_version: bx.htui_version.clone(),
                    enrolled_at: cred.created_at,
                    last_used_at: cred.last_used_at,
                    revoked_at: cred.revoked_at,
                })
            })
            .collect();
        out.sort_by(|a, b| {
            b.enrolled_at
                .cmp(&a.enrolled_at)
                .then_with(|| b.credential_id.cmp(&a.credential_id))
        });
        out
    }

    fn revoke_worker_credential(
        &mut self,
        id: WorkerCredentialId,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        let Some(cred) = self.worker_credentials.get_mut(&id) else {
            return Err(StoreError::NotFound {
                entity: "worker_credential",
                id: id.to_string(),
            });
        };
        if cred.revoked_at.is_some() {
            return Ok(false);
        }
        cred.revoked_at = Some(now);
        let target = cred.target_id;
        self.mark_worker_revoked(target, now);
        Ok(true)
    }

    /// MOD-47 M3 (D5): a revoked worker leaves its enrolled target unreachable.
    fn mark_worker_revoked(&mut self, target: TargetId, now: DateTime<Utc>) {
        if let Some(row) = self.targets.get_mut(&target) {
            row.probe_error = Some(worker_revoked_probe_error());
            row.updated_at = now;
        }
    }

    /// [`ServerStore::apply_enrolled_probe`]: every refusal is decided before the first write.
    fn apply_enrolled_probe(
        &mut self,
        box_id: BoxId,
        report: &EnrolledProbeReport,
        now: DateTime<Utc>,
    ) -> Result<Target> {
        if report.probe.box_id != box_id {
            return Err(StoreError::Constraint(box_scope_mismatch(
                "the probe",
                report.probe.box_id,
                box_id,
            )));
        }
        if let Some(row) = report.agents.iter().find(|row| row.box_id != box_id) {
            return Err(StoreError::Constraint(box_scope_mismatch(
                "an agent row",
                row.box_id,
                box_id,
            )));
        }
        let Some(target) = self
            .targets
            .values()
            .find(|row| {
                row.kind == TargetKind::Enrolled
                    && row.box_id == Some(box_id)
                    && row.retired_at.is_none()
            })
            .map(|row| row.id)
        else {
            return Err(StoreError::NotFound {
                entity: "target",
                id: format!("enrolled target of box {box_id}"),
            });
        };
        if !self
            .worker_credentials
            .values()
            .any(|cred| cred.box_id == box_id && cred.revoked_at.is_none())
        {
            return Err(StoreError::Constraint(no_active_worker_credential(box_id)));
        }
        if let Some(row) = report
            .agents
            .iter()
            .find(|row| !self.agents.contains_key(&row.agent_id))
        {
            return Err(StoreError::Constraint(format!(
                "agent_box.agent_id `{}` references no agent",
                row.agent_id
            )));
        }
        let probe = TargetProbe {
            target,
            at: report.probe.probed_at,
            by: box_id,
            outcome: TargetProbeOutcome::Probed {
                child: report.probe.clone(),
                os_family: report.os_family,
                arch: report.arch.clone(),
                image_digest: None,
            },
        };
        let written = self.record_target_probe(&probe, now)?;
        for row in &report.agents {
            self.upsert_agent_box(row, now)?;
        }
        Ok(written)
    }

    fn revoke_box_credentials(&mut self, box_id: BoxId, now: DateTime<Utc>) -> u64 {
        let mut revoked = Vec::new();
        for cred in self.worker_credentials.values_mut() {
            if cred.box_id == box_id && cred.revoked_at.is_none() {
                cred.revoked_at = Some(now);
                revoked.push(cred.target_id);
            }
        }
        for target in &revoked {
            self.mark_worker_revoked(*target, now);
        }
        revoked.len() as u64
    }
}
