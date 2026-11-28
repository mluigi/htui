//! The scripted tool host: its relay builders, recorders and the host calls.

use super::*;

impl FakeToolHost {
    pub(super) fn open_impl(
        &self,
        scope: ToolScope,
    ) -> std::result::Result<ToolLease, ToolHostError> {
        if let Some(err) = self
            .fail
            .lock()
            .expect("no panic holds the fake tool host's lock")
            .clone()
        {
            return Err(err);
        }
        let prompt = (scope.transport == Transport::Cli && !self.portless.load(Ordering::SeqCst))
            .then(|| htui_agent::prompt_bridge().0);
        let token = {
            let mut opened = self
                .opened
                .lock()
                .expect("no panic holds the fake tool host's lock");
            opened.push(scope);
            format!("fake-token-{}", opened.len() - 1)
        };
        self.live.fetch_add(1, Ordering::SeqCst);
        let live = Arc::clone(&self.live);
        let spec = McpServerSpec {
            name: "htui".to_owned(),
            command: "/fake/htui".to_owned(),
            args: vec!["mcp".to_owned()],
            env: BTreeMap::from([
                (FAKE_ADDR_ENV.to_owned(), "/fake/htui-mcp/s".to_owned()),
                (FAKE_TOKEN_ENV.to_owned(), token),
            ]),
            ..McpServerSpec::default()
        };
        let advertised = self
            .advertised
            .lock()
            .expect("no panic holds the fake tool host's lock")
            .clone();
        Ok(ToolLease::new(spec, prompt, move || {
            live.fetch_sub(1, Ordering::SeqCst);
        })
        .with_tools(advertised))
    }

    /// MOD-44 P29a: [`open`](ToolHost::open), recording whether a shell was given.
    pub(super) fn open_placed_impl(
        &self,
        scope: ToolScope,
        shell: Option<Arc<dyn crate::verify::CommandShell>>,
    ) -> std::result::Result<ToolLease, ToolHostError> {
        let lease = self.open(scope)?;
        self.shells
            .lock()
            .expect("no panic holds the fake tool host's lock")
            .push(shell.is_some());
        Ok(lease)
    }

    /// MOD-117 M3 D8: [`open_placed`](ToolHost::open_placed), recording the env's names and
    /// whether it came with a mask.
    pub(super) fn open_step_impl(
        &self,
        scope: ToolScope,
        shell: Option<Arc<dyn crate::verify::CommandShell>>,
        env: crate::secrets::StepEnv,
    ) -> std::result::Result<ToolLease, ToolHostError> {
        let lease = self.open_placed(scope, shell)?;
        self.steps
            .lock()
            .expect("no panic holds the fake tool host's lock")
            .push(StepEnvSeen {
                names: env.as_map().keys().cloned().collect(),
                masked: env.mask().is_some(),
            });
        Ok(lease)
    }

    pub(super) fn relay_address_impl(&self) -> std::result::Result<Option<String>, ToolHostError> {
        Ok(self
            .relay
            .lock()
            .expect("no panic holds the fake tool host's lock")
            .clone())
    }

    /// Records the call and rewrites the spec as `McpHost` does: the command and
    /// [`FAKE_ADDR_ENV`], nothing else.
    pub(super) fn relayed_impl(
        &self,
        spec: &McpServerSpec,
        binary: &str,
        address: &str,
    ) -> McpServerSpec {
        self.relayed
            .lock()
            .expect("no panic holds the fake tool host's lock")
            .push(RelayedCall {
                server: spec.name.clone(),
                binary: binary.to_owned(),
                address: address.to_owned(),
            });
        let mut relayed = spec.clone();
        relayed.command = binary.to_owned();
        relayed
            .env
            .insert(FAKE_ADDR_ENV.to_owned(), address.to_owned());
        relayed
    }

    /// MOD-44 M2 P24: [`ToolHost::relay_address`] answers `address` from now on (`None` until
    /// then, as a host with no listener).
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    #[must_use]
    pub fn with_relay_address(self, address: &str) -> Self {
        *self
            .relay
            .lock()
            .expect("no panic holds the fake tool host's lock") = Some(address.to_owned());
        self
    }

    /// MOD-44 M2 P24: every [`ToolHost::relayed`] call, in order.
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    #[must_use]
    pub fn relayed_calls(&self) -> Vec<RelayedCall> {
        self.relayed
            .lock()
            .expect("no panic holds the fake tool host's lock")
            .clone()
    }

    /// MOD-44 P29a: for every lease [`ToolHost::open_placed`] lent, in order, whether it was
    /// given a shell.
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    #[must_use]
    pub fn placed_shells(&self) -> Vec<bool> {
        self.shells
            .lock()
            .expect("no panic holds the fake tool host's lock")
            .clone()
    }

    /// MOD-117 M3 D8: for every lease [`ToolHost::open_step`] lent, in order, its env's names and
    /// whether a mask came with it.
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    #[must_use]
    pub fn step_envs(&self) -> Vec<StepEnvSeen> {
        self.steps
            .lock()
            .expect("no panic holds the fake tool host's lock")
            .clone()
    }

    /// Every scope `open` was asked for, in order (refused ones excluded).
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    #[must_use]
    pub fn opened(&self) -> Vec<ToolScope> {
        self.opened
            .lock()
            .expect("no panic holds the fake tool host's lock")
            .clone()
    }

    /// Leases opened and not yet dropped.
    #[must_use]
    pub fn live(&self) -> usize {
        self.live.load(Ordering::SeqCst)
    }

    /// Every `open` answers `err` from now on.
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    #[must_use]
    pub fn failing(self, err: ToolHostError) -> Self {
        *self
            .fail
            .lock()
            .expect("no panic holds the fake tool host's lock") = Some(err);
        self
    }

    /// The scope a lease's token names, as `McpHost` resolves a handshake.
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    #[must_use]
    pub fn scope_for_token(&self, token: &str) -> Option<ToolScope> {
        let index: usize = token.strip_prefix("fake-token-")?.parse().ok()?;
        self.opened
            .lock()
            .expect("no panic holds the fake tool host's lock")
            .get(index)
            .cloned()
    }

    /// MOD-11 T9: every lease from now on comes back without a prompt port, even for a
    /// `Transport::Cli` scope — the host the engine's start-time guard refuses.
    #[must_use]
    pub fn without_prompt_ports(self) -> Self {
        self.portless.store(true, Ordering::SeqCst);
        self
    }

    /// MOD-11 R1 M2: every lease from now on names `tools` as advertised (none by default, so
    /// a case that does not ask sees no pre-approval). The fake reads no scope for it.
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    #[must_use]
    pub fn advertising(self, tools: &[&str]) -> Self {
        *self
            .advertised
            .lock()
            .expect("no panic holds the fake tool host's lock") =
            tools.iter().map(|tool| (*tool).to_owned()).collect();
        self
    }

    /// Whether [`ToolHost::close`] was called (B-19).
    #[must_use]
    pub fn closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }
}
