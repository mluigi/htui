//! MOD-10 D11: one walk's secrets: the environment its sessions receive and the scrubber that
//! guards every byte it persists, as **one object**, so the two cannot drift.
//!
//! MOD-117 M3 D8: beside them, the walk's component layer ([`ComponentLayer`]): the vars of the
//! components its project uses and their passwords, handed to every run step as a [`StepEnv`]
//! and masked by the same scrubber.

use std::collections::BTreeMap;
use std::sync::Arc;

use htui_core::model::{Project, ProjectId};
use htui_core::scrub::{MinimalScrubber, Scrubber, Unmasked};
use htui_core::secret::{ResolvedSecrets, SecretError, SecretFuture, SecretSource};
use serde_json::Value;

/// [`RunSecrets::prepare`]'s [`SecretError::Config`] sentence for a walk asked about a second
/// project (MOD-10 D12's single-project guard). It never fires legitimately: one walk is one run,
/// and one run is one project.
pub const FOREIGN_PROJECT: &str = "this walk's secrets were resolved for another project";

/// One walk's secrets (MOD-10 D11). Owned by `htui-worker`'s `Kit` (one per task) and lent to
/// the engine as both `EngineParts.scrubber` and `EngineParts.secrets`.
///
/// Resolves at most once (`tokio::sync::OnceCell`), for the first project it is asked about, on
/// the first live path of the walk (MOD-10 M3 blueprint A-1) or before `AcceptArtifact`'s verify
/// (A-11). Until then, after a refusal, and for a provider-less project it scrubs with the
/// pattern rules only, exactly as the empty `MinimalScrubber` it replaces. Dropping it zeroizes
/// the resolved map and the scrubber's list.
pub struct RunSecrets {
    source: Option<Arc<dyn SecretSource>>,
    /// The pattern-only scrubber: `MinimalScrubber::new([])`.
    patterns: MinimalScrubber,
    /// Boxed so the struct stays small in every future that holds it (blueprint H-1).
    slot: tokio::sync::OnceCell<Box<Bound>>,
    /// MOD-117 D8: the component layer, bound once beside `slot` (a provider-less project
    /// never binds `slot`).
    components: tokio::sync::OnceCell<Box<Components>>,
}

/// MOD-117 D8: what a run's components add to its steps: the components' vars (no password among
/// them) and their passwords (a password's `project_var` → the password). Its `Debug` prints key
/// names only.
pub struct ComponentLayer {
    /// The run env's vars (`instance::run_env`), never a password.
    pub vars: BTreeMap<String, String>,
    /// The passwords, masked wherever the walk persists output.
    pub secrets: ResolvedSecrets,
}

impl core::fmt::Debug for ComponentLayer {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ComponentLayer")
            .field("vars", &self.vars.keys().collect::<Vec<_>>())
            .field("secrets", &self.secrets)
            .finish()
    }
}

/// MOD-117 D8: the env a run step receives from its components (a session's, a verify's, a
/// shell's), with the mask over its passwords. Cheap to clone. The default is empty and masks
/// nothing.
#[derive(Clone, Default)]
pub struct StepEnv {
    env: Arc<BTreeMap<String, String>>,
    mask: Option<Arc<MinimalScrubber>>,
}

impl StepEnv {
    /// The vars, then the passwords over them.
    #[must_use]
    pub fn as_map(&self) -> &BTreeMap<String, String> {
        &self.env
    }

    /// The scrubber over the passwords; `None` when the layer has none.
    #[must_use]
    pub fn mask(&self) -> Option<&Arc<MinimalScrubber>> {
        self.mask.as_ref()
    }

    /// Whether the env sets nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.env.is_empty()
    }

    /// `base`, with this env's mask over it; `base` itself when there is no mask.
    #[must_use]
    pub fn layered(&self, base: Arc<dyn Scrubber>) -> Arc<dyn Scrubber> {
        match &self.mask {
            Some(mask) => Arc::new(Layered {
                base,
                mask: mask.clone(),
            }),
            None => base,
        }
    }
}

impl PartialEq for StepEnv {
    /// The env only: the mask is built from it.
    fn eq(&self, other: &Self) -> bool {
        self.env == other.env
    }
}

impl Eq for StepEnv {}

impl core::fmt::Debug for StepEnv {
    /// `StepEnv { names: ["DATABASE_URL", "DB_PASSWORD"], masked: true }`: names, never a value.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("StepEnv")
            .field("names", &self.env.keys().collect::<Vec<_>>())
            .field("masked", &self.mask.is_some())
            .finish()
    }
}

/// [`StepEnv::layered`]'s scrubber: the base, then the mask.
#[derive(Debug)]
struct Layered {
    base: Arc<dyn Scrubber>,
    mask: Arc<MinimalScrubber>,
}

impl Scrubber for Layered {
    fn scrub(&self, value: &mut Value) -> Result<(), Unmasked> {
        self.base.scrub(value)?;
        self.mask.scrub(value)
    }

    fn hold_back(&self) -> usize {
        self.base.hold_back().max(self.mask.hold_back())
    }
}

/// The bound component layer: the project it was bound for and its step env.
struct Components {
    project: ProjectId,
    env: StepEnv,
}

/// What the slot holds: the project it was resolved for (D12's single-project guard) and the
/// outcome, a refusal included (D12: "the failure is cached").
struct Bound {
    project: ProjectId,
    outcome: Result<Resolved, SecretError>,
}

/// A successful resolution: the map (zeroized on drop, M2) and the scrubber built from it
/// (zeroized on drop, MOD-10 D17).
struct Resolved {
    secrets: ResolvedSecrets,
    scrubber: MinimalScrubber,
}

impl RunSecrets {
    /// A walk's secrets over `source` (`None`: a process without one; a provider project is then
    /// refused with `Config`). Builds nothing and reads nothing.
    #[must_use]
    pub fn new(source: Option<Arc<dyn SecretSource>>) -> Self {
        Self {
            source,
            patterns: MinimalScrubber::new([]),
            slot: tokio::sync::OnceCell::new(),
            components: tokio::sync::OnceCell::new(),
        }
    }

    /// `new(None)`: for engines that resolve nothing (tests, tools).
    #[must_use]
    pub fn none() -> Self {
        Self::new(None)
    }

    /// MOD-10 D12: makes this walk's secrets ready for `project`.
    ///
    /// 1. The slot is already bound: to another project → `Config(FOREIGN_PROJECT)` (fail
    ///    closed, provider-less or not); to this one → its cached outcome, no second call.
    /// 2. `project.secret_provider` is `None` → `Ok(())`, the slot stays unbound, the source is
    ///    never called.
    /// 3. Otherwise the slot's `get_or_init` runs [`htui_core::secret::resolve_project`] once for
    ///    every concurrent caller; the bound project is compared again after it (two callers
    ///    racing with two projects); the outcome is answered (a refusal cloned).
    ///
    /// On success the short keys of `from_resolved` are logged once at `warn` by **name**
    /// (`project`, `keys`), never by value (D17).
    ///
    /// # Errors
    /// The cached refusal: a column fault, no source, the source's or the provider's error, a
    /// reserved key ([`SecretError`]), or [`FOREIGN_PROJECT`].
    pub fn prepare<'a>(&'a self, project: &'a Project) -> SecretFuture<'a, ()> {
        Box::pin(async move {
            if let Some(bound) = self.slot.get() {
                return answer(bound, project.id);
            }
            if project.secret_provider.is_none() {
                return Ok(());
            }
            let bound = self
                .slot
                .get_or_init(|| async {
                    let outcome = htui_core::secret::resolve_project(
                        self.source.as_deref(),
                        project,
                    )
                    .await
                    .map(|resolved| {
                        // `resolve_project` answers `None` only for a provider-less project,
                        // which returned above; an empty map is the safe reading anyway.
                        let secrets =
                            resolved.unwrap_or_else(|| ResolvedSecrets::new(BTreeMap::new()));
                        let (scrubber, short) = MinimalScrubber::from_resolved(secrets.as_map());
                        if !short.is_empty() {
                            tracing::warn!(
                                project = %project.id,
                                keys = ?short,
                                "these secrets are shorter than the masking floor: injected, \
                                 not masked"
                            );
                        }
                        Resolved { secrets, scrubber }
                    });
                    Box::new(Bound {
                        project: project.id,
                        outcome,
                    })
                })
                .await;
            answer(bound, project.id)
        })
    }

    /// MOD-10 D12: [`Self::prepare`], then the env a session of `project` receives: the
    /// resolved map cloned, or empty for a provider-less project. Nothing else ever goes in
    /// (R-SEC-2).
    ///
    /// # Errors
    /// As [`Self::prepare`].
    pub fn env_for<'a>(
        &'a self,
        project: &'a Project,
    ) -> SecretFuture<'a, BTreeMap<String, String>> {
        Box::pin(async move {
            self.prepare(project).await?;
            Ok(match self.slot.get().map(|bound| &bound.outcome) {
                Some(Ok(resolved)) => resolved.secrets.as_map().clone(),
                Some(Err(_)) | None => BTreeMap::new(),
            })
        })
    }

    /// MOD-117 D8: binds the walk's component layer for `project`, once. The mask over
    /// `layer.secrets` is built here; their short keys are logged by name (D17). A second bind
    /// for the same project is ignored.
    ///
    /// # Errors
    /// [`SecretError::Config`] with [`FOREIGN_PROJECT`] when `project` is not the one the
    /// secrets were resolved for, or not an earlier layer's.
    pub fn bind_components(
        &self,
        project: ProjectId,
        layer: ComponentLayer,
    ) -> Result<(), SecretError> {
        if self
            .slot
            .get()
            .is_some_and(|bound| bound.project != project)
        {
            return Err(SecretError::Config(FOREIGN_PROJECT.to_owned()));
        }
        if self.components.get().is_none() {
            // Losing a race to another bind is answered below, as an earlier bind.
            let _ = self
                .components
                .set(Box::new(Components::build(project, layer)));
        }
        match self.components.get() {
            Some(bound) if bound.project != project => {
                Err(SecretError::Config(FOREIGN_PROJECT.to_owned()))
            }
            Some(_) | None => Ok(()),
        }
    }

    /// Whether a component layer is bound (MOD-117 D9: one bring-up per walk).
    #[must_use]
    pub fn components_bound(&self) -> bool {
        self.components.get().is_some()
    }

    /// The bound layer's step env (the vars, then the passwords over them); empty when unbound.
    #[must_use]
    pub fn component_env(&self) -> StepEnv {
        self.components
            .get()
            .map(|bound| bound.env.clone())
            .unwrap_or_default()
    }

    /// The scrubber in force: the resolved one once bound `Ok`, else `patterns`.
    fn active(&self) -> &MinimalScrubber {
        match self.slot.get().map(|bound| &bound.outcome) {
            Some(Ok(resolved)) => &resolved.scrubber,
            Some(Err(_)) | None => &self.patterns,
        }
    }
}

/// The bound slot's answer for `project`: the foreign-project refusal, or its cached outcome.
fn answer(bound: &Bound, project: ProjectId) -> Result<(), SecretError> {
    if bound.project != project {
        return Err(SecretError::Config(FOREIGN_PROJECT.to_owned()));
    }
    match &bound.outcome {
        Ok(_) => Ok(()),
        Err(cause) => Err(cause.clone()),
    }
}

impl Components {
    /// The layer as a step env: the vars, then the passwords over them, and the mask built once.
    fn build(project: ProjectId, layer: ComponentLayer) -> Self {
        let ComponentLayer { mut vars, secrets } = layer;
        let mask = if secrets.is_empty() {
            None
        } else {
            let (mask, short) = MinimalScrubber::from_resolved(secrets.as_map());
            if !short.is_empty() {
                tracing::warn!(
                    project = %project,
                    keys = ?short,
                    "these component passwords are shorter than the masking floor: injected, \
                     not masked"
                );
            }
            Some(Arc::new(mask))
        };
        vars.extend(
            secrets
                .as_map()
                .iter()
                .map(|(key, value)| (key.clone(), value.clone())),
        );
        Self {
            project,
            env: StepEnv {
                env: Arc::new(vars),
                mask,
            },
        }
    }
}

impl Scrubber for RunSecrets {
    /// The active scrubber, then the component layer's mask (MOD-117 D8).
    fn scrub(&self, value: &mut Value) -> Result<(), Unmasked> {
        self.active().scrub(value)?;
        match self.components.get().and_then(|bound| bound.env.mask()) {
            Some(mask) => mask.scrub(value),
            None => Ok(()),
        }
    }

    /// MOD-10 D18: delegates, so a long resolved secret widens the recorder's seam; the larger
    /// of the active scrubber's and the component mask's (MOD-117 D8).
    fn hold_back(&self) -> usize {
        let layer = self
            .components
            .get()
            .and_then(|bound| bound.env.mask())
            .map_or(0, |mask| mask.hold_back());
        self.active().hold_back().max(layer)
    }
}

impl core::fmt::Debug for RunSecrets {
    /// `RunSecrets { source: true, state: "unresolved" | "resolved" | "refused", keys: 3,
    /// component_keys: 2 }`: no value and no key name.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let (state, keys) = match self.slot.get().map(|bound| &bound.outcome) {
            None => ("unresolved", 0),
            Some(Ok(resolved)) => ("resolved", resolved.secrets.len()),
            Some(Err(_)) => ("refused", 0),
        };
        f.debug_struct("RunSecrets")
            .field("source", &self.source.is_some())
            .field("state", &state)
            .field("keys", &keys)
            .field(
                "component_keys",
                &self
                    .components
                    .get()
                    .map_or(0, |bound| bound.env.as_map().len()),
            )
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use htui_core::model::{Project, ProjectId, UserId};
    use htui_core::scrub::{PATTERN_HOLD_BACK, Scrubber as _};
    use htui_core::secret::fake::{FakeSecretProvider, FakeSecretSource};
    use htui_core::secret::{INFISICAL, NO_SECRET_SOURCE, PROVIDER_WITHOUT_SCOPE, SecretError};
    use serde_json::{Value, json};

    use super::{ComponentLayer, FOREIGN_PROJECT, RunSecrets, StepEnv};

    const SCOPE: &str = r#"{"project_id":"p1","environment":"dev","path":"/"}"#;

    /// A process's secret source, or none.
    type Source = Option<Arc<dyn htui_core::secret::SecretSource>>;
    /// Long and not pattern-shaped, so a refusal can never stand in for a mask.
    const VALUE: &str = "zq7-resolved-value-0123456789";
    /// An AWS access key id the pattern rules refuse.
    const AWS: &str = "AKIAIOSFODNN7EXAMPLE";

    fn project(provider: Option<&str>, scope: Option<&str>) -> Project {
        let now = chrono::Utc::now();
        Project {
            id: ProjectId::new(),
            slug: "p".to_owned(),
            name: "P".to_owned(),
            description: String::new(),
            project_type: htui_core::seed::DEFAULT_PROJECT_TYPE.to_owned(),
            owner_workspace_id: None,
            secret_provider: provider.map(str::to_owned),
            secret_scope: scope.map(str::to_owned),
            settings: json!({}),
            target_id: None,
            created_by: UserId::new(),
            created_at: now,
            updated_at: now,
        }
    }

    fn infisical() -> Project {
        project(Some(INFISICAL), Some(SCOPE))
    }

    fn resolving(pairs: &[(&str, &str)]) -> (Arc<FakeSecretProvider>, Arc<FakeSecretSource>) {
        let provider = Arc::new(FakeSecretProvider::resolving(pairs));
        let source = Arc::new(FakeSecretSource::new(provider.clone()));
        (provider, source)
    }

    fn secrets_over(source: &Arc<FakeSecretSource>) -> RunSecrets {
        RunSecrets::new(Some(source.clone()))
    }

    fn scrubbed(secrets: &RunSecrets, text: &str) -> Result<String, String> {
        let mut value = Value::String(text.to_owned());
        secrets
            .scrub(&mut value)
            .map_err(|unmasked| unmasked.rule.to_owned())?;
        Ok(value.as_str().expect("a string stays a string").to_owned())
    }

    #[tokio::test]
    async fn a_provider_less_project_gets_nothing_and_never_touches_the_source() {
        let (provider, source) = resolving(&[("API_KEY", VALUE)]);
        let secrets = secrets_over(&source);
        let plain = project(None, Some("not even json"));

        let env = secrets.env_for(&plain).await.expect("provider-less is Ok");
        assert!(env.is_empty());
        assert_eq!(source.calls(), 0);
        assert_eq!(provider.resolves(), 0);
        assert!(format!("{secrets:?}").contains("unresolved"));

        // The slot stayed unbound, so a provider project (a test bug, H-12, but the slot's
        // reading) still resolves.
        let other = infisical();
        let env = secrets.env_for(&other).await.expect("resolves");
        assert_eq!(env.get("API_KEY").map(String::as_str), Some(VALUE));
    }

    #[tokio::test]
    async fn a_provider_project_resolves_once_for_every_caller() {
        let (provider, source) = resolving(&[("API_KEY", VALUE), ("OTHER", "another-value-1234")]);
        let secrets = secrets_over(&source);
        let project = infisical();

        let concurrent = futures::future::join_all((0..3).map(|_| secrets.env_for(&project))).await;
        let mut envs: Vec<BTreeMap<String, String>> = concurrent
            .into_iter()
            .map(|env| env.expect("resolves"))
            .collect();
        for _ in 0..3 {
            envs.push(secrets.env_for(&project).await.expect("cached"));
        }
        assert_eq!(source.calls(), 1);
        assert_eq!(provider.resolves(), 1);
        assert!(envs.windows(2).all(|pair| pair[0] == pair[1]));
    }

    /// R-SEC-2: the env is the resolved map, key for key, and nothing else.
    #[tokio::test]
    async fn the_env_is_the_resolved_map_and_nothing_else() {
        let (_provider, source) =
            resolving(&[("API_KEY", VALUE), ("DB_PASSWORD", "pw-0123456789")]);
        let secrets = secrets_over(&source);
        let env = secrets.env_for(&infisical()).await.expect("resolves");
        assert_eq!(
            env,
            BTreeMap::from([
                ("API_KEY".to_owned(), VALUE.to_owned()),
                ("DB_PASSWORD".to_owned(), "pw-0123456789".to_owned()),
            ])
        );
    }

    #[tokio::test]
    async fn before_resolution_only_the_pattern_rules_apply() {
        let (_provider, source) = resolving(&[("API_KEY", VALUE)]);
        let secrets = secrets_over(&source);

        assert_eq!(scrubbed(&secrets, VALUE), Ok(VALUE.to_owned()));
        assert_eq!(
            scrubbed(&secrets, &format!("key {AWS}")),
            Err("aws_access_key_id".to_owned())
        );
        assert_eq!(secrets.hold_back(), PATTERN_HOLD_BACK - 1);
    }

    #[tokio::test]
    async fn after_resolution_the_values_are_masked_and_the_seam_widens() {
        let long = "y".repeat(200);
        let (_provider, source) = resolving(&[("API_KEY", VALUE), ("LONG", &long)]);
        let secrets = secrets_over(&source);
        secrets.prepare(&infisical()).await.expect("resolves");

        let masked = scrubbed(&secrets, &format!("echo {VALUE} done")).expect("masked");
        assert!(!masked.contains(VALUE), "{masked}");
        assert!(masked.contains("[REDACTED]"), "{masked}");
        // The pattern rules still apply after resolution.
        assert_eq!(
            scrubbed(&secrets, &format!("key {AWS}")),
            Err("aws_access_key_id".to_owned())
        );
        // MOD-10 D18 (blueprint H-5): `RunSecrets` delegates `hold_back`, it does not answer 0.
        assert_eq!(secrets.hold_back(), 199);
    }

    #[tokio::test]
    async fn a_refusal_is_cached_and_never_retried() {
        let cause = SecretError::Unreachable {
            endpoint: "/api/v1/auth/universal-auth/login",
            cause: "connection refused".to_owned(),
        };
        let provider = Arc::new(FakeSecretProvider::failing(cause.clone()));
        let source = Arc::new(FakeSecretSource::new(provider.clone()));
        let secrets = secrets_over(&source);
        let project = infisical();

        let first = secrets.prepare(&project).await;
        let second = secrets.prepare(&project).await;
        assert_eq!(first, Err(cause.clone()));
        assert_eq!(second, Err(cause));
        assert_eq!(source.calls(), 1);
        assert_eq!(provider.resolves(), 1);
        assert_eq!(secrets.hold_back(), PATTERN_HOLD_BACK - 1);
        assert!(format!("{secrets:?}").contains("refused"));
    }

    #[tokio::test]
    async fn a_second_project_is_refused() {
        let (_provider, source) = resolving(&[("API_KEY", VALUE)]);
        let secrets = secrets_over(&source);
        secrets.prepare(&infisical()).await.expect("bound to A");

        let foreign = Err(SecretError::Config(FOREIGN_PROJECT.to_owned()));
        assert_eq!(secrets.prepare(&infisical()).await, foreign);
        assert_eq!(secrets.prepare(&project(None, None)).await, foreign);
        assert_eq!(
            secrets
                .env_for(&project(None, None))
                .await
                .map(|env| env.len()),
            Err(SecretError::Config(FOREIGN_PROJECT.to_owned()))
        );
        assert_eq!(source.calls(), 1);
    }

    #[tokio::test]
    async fn each_column_or_source_fault_refuses_with_its_sentence() {
        let resolving_source = || {
            Some(Arc::new(FakeSecretSource::new(Arc::new(
                FakeSecretProvider::resolving(&[("API_KEY", VALUE)]),
            ))) as Arc<dyn htui_core::secret::SecretSource>)
        };
        let reserved = || {
            Some(Arc::new(FakeSecretSource::new(Arc::new(
                FakeSecretProvider::resolving(&[
                    ("API_KEY", VALUE),
                    ("HTUI_MCP_TOKEN", "shadowing-value-123"),
                ]),
            ))) as Arc<dyn htui_core::secret::SecretSource>)
        };
        let vault = || {
            Some(Arc::new(FakeSecretSource::new(Arc::new(
                FakeSecretProvider::resolving(&[("API_KEY", VALUE)]).with_kind("vault"),
            ))) as Arc<dyn htui_core::secret::SecretSource>)
        };
        let cases: Vec<(&str, Source, Project, String)> = vec![
            (
                "no source",
                None,
                infisical(),
                SecretError::Config(NO_SECRET_SOURCE.to_owned()).to_string(),
            ),
            (
                "unknown kind",
                resolving_source(),
                project(Some("vault"), Some(SCOPE)),
                "secret provider configuration: project.secret_provider \"vault\" is not a \
                 provider this build knows (expected \"infisical\")"
                    .to_owned(),
            ),
            (
                "no scope",
                resolving_source(),
                project(Some(INFISICAL), None),
                SecretError::Config(PROVIDER_WITHOUT_SCOPE.to_owned()).to_string(),
            ),
            (
                "bad scope",
                resolving_source(),
                project(
                    Some(INFISICAL),
                    Some(r#"{"project_id":"","environment":"dev"}"#),
                ),
                "secret provider configuration: the secret scope has an empty project_id"
                    .to_owned(),
            ),
            (
                "reserved key",
                reserved(),
                infisical(),
                SecretError::ReservedKey {
                    key: "HTUI_MCP_TOKEN".to_owned(),
                }
                .to_string(),
            ),
            (
                "kind mismatch",
                vault(),
                infisical(),
                "secret provider configuration: the secret source answered a `vault` provider \
                 for a `infisical` project"
                    .to_owned(),
            ),
        ];
        for (case, source, project, sentence) in cases {
            let secrets = RunSecrets::new(source);
            let refused = secrets.prepare(&project).await.expect_err(case);
            assert_eq!(refused.to_string(), sentence, "{case}");
            assert_eq!(
                secrets.env_for(&project).await,
                Err(refused),
                "{case}: cached"
            );
            assert_eq!(scrubbed(&secrets, VALUE), Ok(VALUE.to_owned()), "{case}");
        }
    }

    #[tokio::test]
    async fn short_values_are_injected_and_not_masked() {
        let (_provider, source) = resolving(&[("PIN", "123"), ("API_KEY", VALUE)]);
        let secrets = secrets_over(&source);
        let env = secrets.env_for(&infisical()).await.expect("resolves");
        assert_eq!(env.get("PIN").map(String::as_str), Some("123"));
        assert_eq!(scrubbed(&secrets, "pin 123"), Ok("pin 123".to_owned()));
    }

    #[tokio::test]
    async fn the_debug_names_no_value_and_no_key() {
        let (_provider, source) = resolving(&[("API_KEY", VALUE)]);
        let secrets = secrets_over(&source);
        let before = format!("{secrets:?}");
        secrets.prepare(&infisical()).await.expect("resolves");
        let after = format!("{secrets:?}");
        assert_eq!(
            after,
            r#"RunSecrets { source: true, state: "resolved", keys: 1, component_keys: 0 }"#
        );
        for rendered in [before, after] {
            assert!(!rendered.contains(VALUE), "{rendered}");
            assert!(!rendered.contains("API_KEY"), "{rendered}");
        }
    }

    /// A component password: 64 lowercase hex, as MOD-117 D5 generates.
    const PASSWORD: &str = "0f1e2d3c4b5a69788796a5b4c3d2e1f00f1e2d3c4b5a69788796a5b4c3d2e1f0";
    /// A component var: the connection URL, which names no password.
    const URL: &str = "postgres://app@127.0.0.1:5432/app";

    fn layer(vars: &[(&str, &str)], secrets: &[(&str, &str)]) -> ComponentLayer {
        let owned = |pairs: &[(&str, &str)]| -> BTreeMap<String, String> {
            pairs
                .iter()
                .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                .collect()
        };
        ComponentLayer {
            vars: owned(vars),
            secrets: htui_core::secret::ResolvedSecrets::new(owned(secrets)),
        }
    }

    /// A layer of one URL var and one password, the var of the same name under it.
    fn db_layer() -> ComponentLayer {
        layer(
            &[("DATABASE_URL", URL), ("DB_PASSWORD", "from-the-vars")],
            &[("DB_PASSWORD", PASSWORD)],
        )
    }

    /// MOD-117 D8: the step env is the vars, then the passwords over them; unbound, it is empty.
    #[test]
    fn component_env_layers_passwords_over_vars() {
        let secrets = RunSecrets::none();
        assert!(!secrets.components_bound());
        assert_eq!(secrets.component_env(), StepEnv::default());
        assert!(secrets.component_env().is_empty());
        assert!(secrets.component_env().mask().is_none());

        secrets
            .bind_components(ProjectId::new(), db_layer())
            .expect("the first bind");
        assert!(secrets.components_bound());
        let env = secrets.component_env();
        assert!(!env.is_empty());
        assert_eq!(
            env.as_map(),
            &BTreeMap::from([
                ("DATABASE_URL".to_owned(), URL.to_owned()),
                ("DB_PASSWORD".to_owned(), PASSWORD.to_owned()),
            ])
        );
        assert!(env.mask().is_some(), "a layer with a password masks it");

        let bare = RunSecrets::none();
        bare.bind_components(ProjectId::new(), layer(&[("A", "1")], &[]))
            .expect("a vars-only bind");
        assert!(bare.components_bound());
        assert!(bare.component_env().mask().is_none(), "nothing to mask");
    }

    /// R-SEC-2: `env_for` stays the resolved map; the layer reaches a step only through
    /// `component_env`.
    #[tokio::test]
    async fn env_for_ignores_the_layer() {
        let (_provider, source) = resolving(&[("API_KEY", VALUE)]);
        let secrets = secrets_over(&source);
        let project = infisical();
        secrets
            .bind_components(project.id, db_layer())
            .expect("an unbound slot takes any project");
        let env = secrets.env_for(&project).await.expect("resolves");
        assert_eq!(
            env,
            BTreeMap::from([("API_KEY".to_owned(), VALUE.to_owned())])
        );
        assert!(secrets.components_bound());
    }

    #[tokio::test]
    async fn the_scrubber_masks_a_component_password_and_not_a_url() {
        let (_provider, source) = resolving(&[("API_KEY", VALUE)]);
        let secrets = secrets_over(&source);
        let project = infisical();
        secrets.prepare(&project).await.expect("resolves");
        secrets
            .bind_components(project.id, db_layer())
            .expect("the resolved project");

        let masked =
            scrubbed(&secrets, &format!("url {URL} pw {PASSWORD} key {VALUE}")).expect("masked");
        assert!(masked.contains(URL), "{masked}");
        assert!(!masked.contains(PASSWORD), "{masked}");
        assert!(!masked.contains(VALUE), "{masked}");
        assert_eq!(masked.matches("[REDACTED]").count(), 2, "{masked}");
        // The pattern rules still apply over both.
        assert_eq!(
            scrubbed(&secrets, &format!("key {AWS}")),
            Err("aws_access_key_id".to_owned())
        );

        // `hold_back` is the larger of the two.
        let long = "z".repeat(150);
        let wide = RunSecrets::none();
        wide.bind_components(ProjectId::new(), layer(&[], &[("LONG", &long)]))
            .expect("binds");
        assert_eq!(wide.hold_back(), 149);
        assert_eq!(scrubbed(&wide, &long), Ok("[REDACTED]".to_owned()));
    }

    #[test]
    fn a_layer_for_another_project_is_refused() {
        let secrets = RunSecrets::none();
        secrets
            .bind_components(ProjectId::new(), db_layer())
            .expect("the first bind");
        assert_eq!(
            secrets.bind_components(ProjectId::new(), layer(&[("B", "2")], &[])),
            Err(SecretError::Config(FOREIGN_PROJECT.to_owned()))
        );
        assert_eq!(
            secrets.component_env().as_map().get("DATABASE_URL"),
            Some(&URL.to_owned())
        );
    }

    #[tokio::test]
    async fn a_layer_for_a_project_other_than_the_resolved_one_is_refused() {
        let (_provider, source) = resolving(&[("API_KEY", VALUE)]);
        let secrets = secrets_over(&source);
        let project = infisical();
        secrets.prepare(&project).await.expect("resolves");

        assert_eq!(
            secrets.bind_components(ProjectId::new(), db_layer()),
            Err(SecretError::Config(FOREIGN_PROJECT.to_owned()))
        );
        assert!(!secrets.components_bound());
        secrets
            .bind_components(project.id, db_layer())
            .expect("the resolved project binds");
        assert!(secrets.components_bound());
    }

    #[test]
    fn a_second_bind_keeps_the_first() {
        let secrets = RunSecrets::none();
        let project = ProjectId::new();
        secrets
            .bind_components(project, db_layer())
            .expect("the first bind");
        secrets
            .bind_components(project, layer(&[("OTHER", "x")], &[]))
            .expect("a second bind for the same project is ignored");
        let env = secrets.component_env();
        assert!(env.as_map().contains_key("DATABASE_URL"));
        assert!(!env.as_map().contains_key("OTHER"));
    }

    #[test]
    fn step_env_debug_prints_names_only() {
        let secrets = RunSecrets::none();
        secrets
            .bind_components(ProjectId::new(), db_layer())
            .expect("binds");
        let env = format!("{:?}", secrets.component_env());
        assert_eq!(
            env,
            r#"StepEnv { names: ["DATABASE_URL", "DB_PASSWORD"], masked: true }"#
        );
        let layer = format!("{:?}", db_layer());
        let run = format!("{secrets:?}");
        assert!(run.contains("component_keys: 2"), "{run}");
        for rendered in [env, layer, run] {
            assert!(!rendered.contains(PASSWORD), "{rendered}");
            assert!(!rendered.contains(URL), "{rendered}");
            assert!(!rendered.contains("from-the-vars"), "{rendered}");
        }
    }

    #[test]
    fn layered_masks_base_and_layer() {
        let base_secret = "base-secret-0123456789";
        let base: Arc<dyn htui_core::scrub::Scrubber> =
            Arc::new(htui_core::scrub::MinimalScrubber::new([
                base_secret.to_owned()
            ]));
        assert!(Arc::ptr_eq(
            &StepEnv::default().layered(base.clone()),
            &base
        ));

        let secrets = RunSecrets::none();
        secrets
            .bind_components(ProjectId::new(), db_layer())
            .expect("binds");
        let layered = secrets.component_env().layered(base.clone());
        let mut value = Value::String(format!("{base_secret} {PASSWORD} {URL}"));
        layered.scrub(&mut value).expect("masked");
        let text = value.as_str().expect("a string");
        assert!(!text.contains(base_secret), "{text}");
        assert!(!text.contains(PASSWORD), "{text}");
        assert!(text.contains(URL), "{text}");
        assert_eq!(layered.hold_back(), base.hold_back());

        let long = "q".repeat(120);
        let wide = RunSecrets::none();
        wide.bind_components(ProjectId::new(), layer(&[], &[("LONG", &long)]))
            .expect("binds");
        assert_eq!(wide.component_env().layered(base).hold_back(), 119);
    }

    #[test]
    fn run_secrets_is_a_send_sync_scrubber() {
        fn assert_scrubber<T: htui_core::scrub::Scrubber + Send + Sync + 'static>() {}
        assert_scrubber::<RunSecrets>();
        let secrets = RunSecrets::none();
        let _: &dyn htui_core::scrub::Scrubber = &secrets;
    }
}
