//! The workspace and project forms, the wizard, the edit, delete and target flows of the Workspaces tab.

use super::*;

impl WorkspacesTab {
    /// MOD-116 M3 D1: `N`: the chooser, `workspace` then `project in <name>` for the selected
    /// row's workspace; with no workspace listed, the workspace form at once.
    pub(super) fn begin_new(&mut self) {
        if self.workspaces.is_empty() {
            self.mode = Mode::Workspace(Box::new(WorkspaceForm::new(self.home.as_deref())));
            return;
        }
        let mut rows = vec![ChoiceRow {
            label: "workspace".to_owned(),
            note: None,
            enabled: true,
            value: NewWhat::Workspace,
        }];
        if let Some(summary) = self
            .cursor
            .filter(|entry| self.holds(*entry))
            .and_then(|entry| self.summary(entry.workspace()))
        {
            rows.push(ChoiceRow {
                label: format!("project in {}", summary.name),
                note: None,
                enabled: true,
                value: NewWhat::Project(summary.workspace_id),
            });
            // MOD-117 M2 D14: the add-component wizard, for the workspace.
            rows.push(ChoiceRow {
                label: format!("component in {}", summary.name),
                note: None,
                enabled: true,
                value: NewWhat::Component(summary.workspace_id),
            });
        }
        self.mode = Mode::Choosing(Chooser::new(NEW_TITLE, rows, 0));
    }

    /// The chooser's answer: the form it names; a second project while one is out is told (D7).
    /// MOD-117 M2 D14: a component opens the wizard for the workspace.
    pub(super) fn chosen(&mut self, what: NewWhat, ctx: &Ctx<'_>) {
        self.mode = match what {
            NewWhat::Component(workspace) => {
                self.mode = Mode::Browse;
                self.begin_wizard(workspace, None, ctx);
                return;
            }
            NewWhat::Workspace => {
                Mode::Workspace(Box::new(WorkspaceForm::new(self.home.as_deref())))
            }
            NewWhat::Project(_) if self.creating.is_some() => {
                self.tell(NEW_PROJECT_TITLE, STILL_CREATING.to_owned());
                Mode::Browse
            }
            NewWhat::Project(workspace) => {
                let folder = match &self.overview {
                    Some((of, Held::Read(overview))) if *of == workspace => overview.folder.clone(),
                    _ => None,
                };
                Mode::Project(Box::new(ProjectForm::new(
                    workspace,
                    &self.name_of(workspace),
                    folder,
                    self.home.as_deref(),
                )))
            }
        };
    }

    /// MOD-116 M3: a key while the chooser ([`views::WORKSPACES_PICK`]) or a form
    /// ([`views::WORKSPACES_FORM`]) is up; `None` while browsing.
    pub(super) fn mode_key(&mut self, key: KeyEvent, ctx: &Ctx<'_>) -> Option<Handled> {
        let pressed = ctx.pressed(&key);
        let keys = ctx.keys();
        let outcome = match &mut self.mode {
            Mode::Browse => return None,
            Mode::Choosing(chooser) => {
                let stack = views::WORKSPACES_PICK;
                let act = keys.actions(stack, pressed).first().copied();
                let Some(act @ (Act::ListDown | Act::ListUp | Act::ConfirmYes | Act::ConfirmNo)) =
                    act
                else {
                    return Some(modal_rest(stack, pressed));
                };
                match chooser.on_act(act) {
                    ChooserOutcome::Stay | ChooserOutcome::Disabled(_) => {}
                    ChooserOutcome::Chosen(what) => self.chosen(what, ctx),
                    ChooserOutcome::Closed => self.mode = Mode::Browse,
                }
                return Some(Handled::Consumed);
            }
            Mode::Targeting(chooser, workspace, scope_row) => {
                let stack = views::WORKSPACES_PICK;
                let act = keys.actions(stack, pressed).first().copied();
                let Some(act @ (Act::ListDown | Act::ListUp | Act::ConfirmYes | Act::ConfirmNo)) =
                    act
                else {
                    return Some(modal_rest(stack, pressed));
                };
                let (workspace, scope_row) = (*workspace, *scope_row);
                match chooser.on_act(act) {
                    ChooserOutcome::Stay => {}
                    ChooserOutcome::Disabled(index) => {
                        if let Some(TargetPick::Planned { name, owner }) =
                            chooser.row(index).map(|row| row.value.clone())
                        {
                            self.tell(TARGET_TITLE, format!("{name} runs once {owner} lands"));
                        }
                    }
                    ChooserOutcome::Chosen(pick) => {
                        self.mode = Mode::Browse;
                        self.set_target(workspace, scope_row, pick, ctx);
                    }
                    ChooserOutcome::Closed => self.mode = Mode::Browse,
                }
                return Some(Handled::Consumed);
            }
            Mode::Deleting(deleting) => {
                let outcome = deleting.on_key(key, pressed, keys);
                return Some(self.delete_outcome(outcome, ctx));
            }
            Mode::Workspace(form) | Mode::Editing(form) => form.on_key(key, pressed, keys),
            Mode::Project(form) => form.on_key(key, pressed, keys),
            Mode::Wizard(wizard) => {
                let outcome = wizard.on_key(key, ctx);
                return Some(self.wizard_outcome(outcome, ctx));
            }
        };
        Some(self.form_outcome(outcome, ctx))
    }

    /// MOD-117 M2 D14: `N` on the components sub-tab (a project row: a project-only component)
    /// or the chooser's `component in <workspace>`: the wizard over the workspace's held
    /// components, or once their read lands. Offline it is told unavailable (D5).
    pub(super) fn begin_wizard(
        &mut self,
        workspace: WorkspaceId,
        project: Option<ProjectId>,
        ctx: &Ctx<'_>,
    ) {
        if ctx.top_bar.offline() {
            self.tell(components::TITLE, components::UNAVAILABLE.to_owned());
            return;
        }
        match self.components.set_of(workspace) {
            Some(read) => {
                let (wizard, asked) = ComponentWizard::new(read.clone(), project);
                self.wizard_due = None;
                self.mode = Mode::Wizard(Box::new(wizard));
                ctx.request(asked);
            }
            None => {
                self.wizard_due = Some((workspace, project));
                self.components.mark_stale();
                self.components.read_if_due(workspace, ctx);
            }
        }
    }

    /// What the wizard's key or reply asks: a request sent, or the wizard closed.
    pub(super) fn wizard_outcome(&mut self, outcome: WizardOutcome, ctx: &Ctx<'_>) -> Handled {
        match outcome {
            WizardOutcome::Stay => {}
            WizardOutcome::Send(request) => ctx.request(*request),
            WizardOutcome::Close => self.mode = Mode::Browse,
            WizardOutcome::Pass => return Handled::Pass,
        }
        Handled::Consumed
    }

    /// MOD-117 M2 D14: a reply to the wizard. The add landed closes it, and the components
    /// sub-tab shows the new row selected.
    pub(super) fn wizard_reply(&mut self, reply: &StoreReply, ctx: &Ctx<'_>) {
        let Mode::Wizard(wizard) = &mut self.mode else {
            return;
        };
        let (workspace, project) = (wizard.workspace(), wizard.project());
        let outcome = wizard.on_reply(reply);
        if let (WizardOutcome::Close, StoreReply::ComponentsChanged(change)) = (&outcome, reply)
            && let Some(id) = change.landed
        {
            self.mode = Mode::Browse;
            self.subtab = SubTab::Components;
            let entry = project.map_or(Entry::Workspace(workspace), |project| {
                Entry::Project(workspace, project)
            });
            if self.cursor.map(Entry::workspace) != Some(workspace) && self.holds(entry) {
                self.select(entry);
            }
            if let Some(level) = self.level() {
                self.components.select(level, id);
            }
            return;
        }
        let _ = self.wizard_outcome(outcome, ctx);
    }

    /// MOD-117 M2 D14: the wizard asked for before its workspace's components were held opens
    /// once they land; a refused read is told instead.
    pub(super) fn wizard_if_due(&mut self, reply: &StoreReply, ctx: &Ctx<'_>) {
        let Some((workspace, project)) = self.wizard_due else {
            return;
        };
        match reply {
            StoreReply::WorkspaceComponents(read) if read.set.workspace_id == workspace => {
                self.wizard_due = None;
                if matches!(self.mode, Mode::Browse) && self.question.is_none() {
                    self.begin_wizard(workspace, project, ctx);
                }
            }
            StoreReply::Failed { request, message }
                if *request == components::WORKSPACE_COMPONENTS =>
            {
                self.wizard_due = None;
                self.tell(
                    components::TITLE,
                    format!("{}: {message}", components::REFUSED),
                );
            }
            // Another workspace's read was out: this one goes now.
            StoreReply::WorkspaceComponents(_) => self.components.read_if_due(workspace, ctx),
            _ => {}
        }
    }

    /// MOD-116 M3 D5: `e` on a workspace's group or `overview` row: its form, prefilled from the
    /// held overview when it is current, else once a fresh one lands; on a project row, where
    /// projects are edited (D12).
    pub(super) fn begin_edit(&mut self, ctx: &Ctx<'_>) {
        let Some(entry) = self.cursor.filter(|entry| self.holds(*entry)) else {
            return;
        };
        if let Entry::Project(..) = entry {
            self.tell(EDIT_TITLE, PROJECTS_IN_SETTINGS.to_owned());
            return;
        }
        let workspace = entry.workspace();
        let current = !self.stale && self.in_flight != Some(workspace);
        match &self.overview {
            Some((of, Held::Read(overview))) if *of == workspace && current => {
                let form = WorkspaceForm::edit(
                    &overview.tree.workspace,
                    overview.folder.as_deref(),
                    self.home.as_deref(),
                );
                self.mode = Mode::Editing(Box::new(form));
            }
            _ => self.ask(Asked::Edit, ctx),
        }
    }

    /// MOD-116 M3 D5: the fresh overview `asked` waited on has landed: the edit form opens on
    /// it, unless something else is up meanwhile.
    pub(super) fn open_edit(&mut self, overview: &WorkspaceOverview) {
        if matches!(self.mode, Mode::Browse) && self.question.is_none() {
            let form = WorkspaceForm::edit(
                &overview.tree.workspace,
                overview.folder.as_deref(),
                self.home.as_deref(),
            );
            self.mode = Mode::Editing(Box::new(form));
        }
    }

    /// MOD-116 M3 D5: the edit was written: the form closes, the list is read again (the shell
    /// takes a rename of the open workspace from it, D11) and so is the overview.
    pub(super) fn edited(&mut self, workspace: WorkspaceId, ctx: &Ctx<'_>) {
        if matches!(&self.mode, Mode::Editing(form) if form.editing() == Some(workspace)) {
            self.mode = Mode::Browse;
        }
        ctx.request(StoreRequest::Workspaces);
        self.stale = true;
        self.read_if_due(ctx);
    }

    /// MOD-116 M3 D5: the row changed since the form opened: the text stays, the form takes the
    /// row's new token and says so, and the next `Enter` saves over it.
    pub(super) fn edit_stale(
        &mut self,
        workspace: WorkspaceId,
        current: &htui_core::model::Workspace,
        ctx: &Ctx<'_>,
    ) {
        let retry = ctx.keys().label(views::WORKSPACES_FORM, Act::FieldSubmit);
        match &mut self.mode {
            Mode::Editing(form) if form.editing() == Some(workspace) && form.is_busy() => {
                form.retoken(current);
                form.refused(&changed_elsewhere(retry.as_deref()));
            }
            _ => {
                let text = format!(
                    "{} changed elsewhere meanwhile; nothing was saved",
                    current.name
                );
                self.tell(EDIT_TITLE, text);
            }
        }
    }

    /// MOD-116 M3 D10: `d` on a workspace's group or `overview` row: the count goes out and the
    /// box says what it would take; on a project row, where projects are edited (D12).
    pub(super) fn begin_delete(&mut self, ctx: &Ctx<'_>) {
        let Some(entry) = self.cursor.filter(|entry| self.holds(*entry)) else {
            return;
        };
        if let Entry::Project(..) = entry {
            self.tell(DELETE_TITLE, PROJECTS_IN_SETTINGS.to_owned());
            return;
        }
        let workspace = entry.workspace();
        let Some(slug) = self.summary(workspace).map(|summary| summary.slug.clone()) else {
            return;
        };
        let folder = match &self.overview {
            Some((of, Held::Read(overview))) if *of == workspace => overview
                .folder
                .as_deref()
                .map(|folder| shown(folder, self.home.as_deref())),
            _ => None,
        };
        let (deleting, request) = Deleting::begin(workspace, slug, folder);
        self.mode = Mode::Deleting(Box::new(deleting));
        ctx.request(request);
    }

    /// MOD-116 M3 D10: what a delete's key or reply does to the tab.
    pub(super) fn delete_outcome(&mut self, outcome: DeleteOutcome, ctx: &Ctx<'_>) -> Handled {
        match outcome {
            DeleteOutcome::Stay => {}
            DeleteOutcome::Pass => return Handled::Pass,
            DeleteOutcome::Send(request) => ctx.request(request),
            DeleteOutcome::Closed => self.mode = Mode::Browse,
            DeleteOutcome::Told(text) => {
                self.mode = Mode::Browse;
                self.tell(DELETE_TITLE, text);
                ctx.request(StoreRequest::Workspaces);
            }
            DeleteOutcome::Deleted { workspace } => {
                self.mode = Mode::Browse;
                if workspace == ctx.scope.workspace_id {
                    self.reopen = Some(workspace);
                }
                ctx.request(StoreRequest::Workspaces);
                ctx.request(StoreRequest::WorkspaceRunCounts);
                // MOD-117 M3 D12: its containers, by label, once the store forgot it.
                ctx.request(StoreRequest::RetireComponents(
                    crate::component_host::Retire::Workspace(workspace),
                ));
            }
        }
        Handled::Consumed
    }

    /// MOD-116 M3 D9: `T` on any row of a workspace reads what its default target may be; the
    /// picker opens on the reply. One read out at a time.
    pub(super) fn ask_targets(&mut self, ctx: &Ctx<'_>) {
        if self.asking_targets.is_some() {
            return;
        }
        let Some(workspace) = self
            .cursor
            .filter(|entry| self.holds(*entry))
            .map(Entry::workspace)
        else {
            return;
        };
        self.asking_targets = Some(workspace);
        ctx.request(StoreRequest::TargetChoices(workspace));
    }

    /// MOD-116 M3 D9: the picker over `choices`: the Settings default first, then every live
    /// target with its kind; a kind this build does not run is dim and says which item runs it.
    /// A runnable target that is not ready is offered with its why as its note (MOD-44 M3 P45).
    /// The current choice is selected and marked.
    pub(super) fn open_targets(&mut self, workspace: WorkspaceId, choices: &TargetChoices) {
        const CURRENT: &str = "\u{b7} current";
        let mut rows = vec![ChoiceRow {
            label: format!("inherit the Settings default ({})", choices.default_name),
            note: choices.current.is_none().then(|| CURRENT.to_owned()),
            enabled: true,
            value: TargetPick::Inherit,
        }];
        let mut selected = 0;
        for target in &choices.targets {
            let current = choices.current == Some(target.id);
            if current {
                selected = rows.len();
            }
            let mut notes = Vec::new();
            let mut warning = None;
            if let Some(owner) = target.planned {
                notes.push(format!("planned \u{b7} {owner}"));
            } else if let Some(why) = &target.why {
                notes.push(why.clone());
                warning = Some(workspace_setup::target_not_ready(
                    &self.name_of(workspace),
                    &target.name,
                    target.status,
                    why,
                ));
            }
            if current {
                notes.push(CURRENT.to_owned());
            }
            rows.push(ChoiceRow {
                label: format!("{}  {}", target.name, target.kind.as_str()),
                note: (!notes.is_empty()).then(|| notes.join(" ")),
                enabled: target.planned.is_none(),
                value: target
                    .planned
                    .map_or(TargetPick::Target(target.id, warning), |owner| {
                        TargetPick::Planned {
                            name: target.name.clone(),
                            owner: owner.to_owned(),
                        }
                    }),
            });
        }
        let title = format!("Default target of {}", self.name_of(workspace));
        self.mode = Mode::Targeting(
            Chooser::new(title, rows, selected),
            workspace,
            choices.scope_row,
        );
    }

    /// MOD-116 M3 D9: the picker's choice is written on the scope row it was read with; a
    /// workspace with no scope row is told.
    pub(super) fn set_target(
        &mut self,
        workspace: WorkspaceId,
        scope_row: Option<(ProjectId, DateTime<Utc>)>,
        pick: TargetPick,
        ctx: &Ctx<'_>,
    ) {
        let (target, warning) = match pick {
            TargetPick::Inherit => (None, None),
            TargetPick::Target(id, warning) => (Some(id), warning),
            TargetPick::Planned { .. } => return,
        };
        self.target_warning = warning.map(|text| (workspace, text));
        let Some((_, expected)) = scope_row else {
            let text = format!(
                "{} has no scope row, so its default target cannot be set",
                self.name_of(workspace)
            );
            self.tell(TARGET_TITLE, text);
            return;
        };
        ctx.request(StoreRequest::SetWorkspaceTarget {
            workspace,
            expected,
            target,
        });
    }

    /// MOD-116 M3 D9: the scope row moved while the picker was up: nothing was written.
    pub(super) fn target_stale(&mut self, workspace: WorkspaceId, ctx: &Ctx<'_>) {
        let again = ctx
            .keys()
            .label(views::WORKSPACES_BROWSE, Act::WorkspacesTarget)
            .map_or_else(
                || "ask again".to_owned(),
                |key| format!("press {key} again"),
            );
        let text = format!(
            "the default target of {} changed meanwhile; {again}",
            self.name_of(workspace)
        );
        self.tell(TARGET_TITLE, text);
    }

    /// What a form's key does to the tab: a submit is sent (a project's slug held while it is
    /// out, D7); `Esc` closes the form, and a project still out is told it is (D7).
    pub(super) fn form_outcome(&mut self, outcome: FormOutcome, ctx: &Ctx<'_>) -> Handled {
        match outcome {
            FormOutcome::Stay | FormOutcome::Refused => {}
            FormOutcome::Submit(request) => {
                if let StoreRequest::NewProject { slug, .. } = request.as_ref() {
                    self.creating = Some(slug.clone());
                }
                ctx.request(*request);
            }
            FormOutcome::Cancel => {
                let out = matches!(&self.mode, Mode::Project(form) if form.is_busy());
                self.mode = Mode::Browse;
                if out {
                    self.tell(NEW_PROJECT_TITLE, TOLD_WHEN_IT_LANDS.to_owned());
                }
            }
            FormOutcome::Pass => return Handled::Pass,
        }
        Handled::Consumed
    }

    /// MOD-116 M3 D4: the workspace exists: the form closes, the list is read again and the
    /// cursor lands on its group. It is not opened, unless the shell's scope names no workspace
    /// the tab lists (a first start), so the shell is never left without one.
    pub(super) fn workspace_created(&mut self, workspace: &WorkspaceSummary, ctx: &Ctx<'_>) {
        // R1b B4: only the form waiting on it; one opened since the first was closed stays.
        if matches!(&self.mode, Mode::Workspace(form) if form.is_busy()) {
            self.mode = Mode::Browse;
        }
        self.land_on = Some(Entry::Workspace(workspace.workspace_id));
        ctx.request(StoreRequest::Workspaces);
        // Its state (`○ stopped`, PRD Q4) reads from the counts, which list it from now on.
        ctx.request(StoreRequest::WorkspaceRunCounts);
        if self.summary(ctx.scope.workspace_id).is_none() {
            ctx.emit(Action::SetScope {
                workspace: workspace.clone(),
            });
        }
    }

    /// MOD-116 M3 D6, D13: the project exists: its form closes (or, closed already, the outcome
    /// is told), the list and the overview are read again and the cursor lands on its row.
    pub(super) fn project_created(
        &mut self,
        workspace: WorkspaceId,
        project: &ProjectRef,
        repo_path: &str,
        ctx: &Ctx<'_>,
    ) {
        self.creating = None;
        let its_form = matches!(
            &self.mode,
            Mode::Project(form)
                if form.workspace() == workspace && form.slug() == project.slug && form.is_busy()
        );
        if its_form {
            self.mode = Mode::Browse;
        } else {
            let text = format!(
                "Project `{}` is ready in {}: {}",
                project.slug,
                self.name_of(workspace),
                shown(Path::new(repo_path), self.home.as_deref())
            );
            self.tell(NEW_PROJECT_TITLE, text);
        }
        self.land_on = Some(Entry::Project(workspace, project.project_id));
        self.stale = true;
        ctx.request(StoreRequest::Workspaces);
    }

    /// MOD-116 M3 D13: a create or an edit refused (a sentence) or failed (the store's message):
    /// under the form while it is open and waiting, its text kept, else in the box. A refused
    /// target read or write (D9) is told.
    pub(super) fn setup_refused(&mut self, request: &str, why: &str) {
        let why = &self.under_home_text(why);
        match request {
            NEW_PROJECT => {
                let slug = self.creating.take();
                if let Mode::Project(form) = &mut self.mode
                    && form.is_busy()
                {
                    form.refused(why);
                    return;
                }
                let text = match slug {
                    Some(slug) => format!("Project `{slug}` was not created: {why}"),
                    None => format!("The project was not created: {why}"),
                };
                self.tell(NEW_PROJECT_TITLE, text);
            }
            NEW_WORKSPACE => {
                if let Mode::Workspace(form) = &mut self.mode
                    && form.is_busy()
                {
                    form.refused(why);
                    return;
                }
                self.tell(
                    NEW_WORKSPACE_TITLE,
                    format!("The workspace was not created: {why}"),
                );
            }
            EDIT_WORKSPACE => {
                if let Mode::Editing(form) = &mut self.mode
                    && form.is_busy()
                {
                    form.refused(why);
                    return;
                }
                self.tell(EDIT_TITLE, format!("The workspace was not saved: {why}"));
            }
            TARGET_CHOICES => {
                self.asking_targets = None;
                self.tell(TARGET_TITLE, format!("The targets cannot be read: {why}"));
            }
            _ => self.tell(
                TARGET_TITLE,
                format!("The default target was not set: {why}"),
            ),
        }
    }

    /// MOD-116 M3 D11 (Hierarchy's D11, mirrored): the open workspace's listed projects differ
    /// from the scope's, so the scope follows the list (a project created here reaches the
    /// Backlog). The shell refuses it while an in-pane editor is open.
    pub(super) fn follow_scope(&self, ctx: &Ctx<'_>) {
        let Some(summary) = self.summary(ctx.scope.workspace_id) else {
            return;
        };
        if Scope::from_workspace(summary).project_ids != ctx.scope.project_ids {
            ctx.emit(Action::SetScope {
                workspace: summary.clone(),
            });
        }
    }

    /// MOD-116 M3: the open form's keys, through [`views::WORKSPACES_FORM`]: the source choice's
    /// own first while it has the focus, `Esc close` alone while the request is out (R1b B1, B5);
    /// none without a form or while a question is up.
    pub(super) fn form_hints(&self, ctx: &Ctx<'_>) -> Option<Line<'static>> {
        let spec = match (&self.question, &self.mode) {
            (None, Mode::Workspace(form) | Mode::Editing(form)) if form.is_busy() => BUSY_FORM_HINT,
            (None, Mode::Project(form)) if form.is_busy() => BUSY_FORM_HINT,
            (None, Mode::Workspace(_)) => WORKSPACE_FORM_HINT,
            (None, Mode::Editing(_)) => EDIT_FORM_HINT,
            (None, Mode::Project(form)) if form.on_source() => SOURCE_FORM_HINT,
            (None, Mode::Project(_)) => PROJECT_FORM_HINT,
            _ => return None,
        };
        key_line(ctx.keys().hint(views::WORKSPACES_FORM, spec), ctx.theme)
    }

    /// MOD-116 M3: the open form in `area`, titled for what it creates, `hints` on the border.
    pub(super) fn render_form(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        focus: Focus,
        hints: Option<&Line<'static>>,
        ctx: &Ctx<'_>,
    ) {
        // MOD-117 M2 D14: the wizard draws its own pane, its keys on its border.
        if let Mode::Wizard(wizard) = &self.mode {
            wizard.render(frame, area, focus, ctx);
            return;
        }
        let inner = Pane::inner(area);
        let (title, lines) = match &self.mode {
            Mode::Workspace(form) | Mode::Editing(form) => {
                (form.title(), form.lines(inner.width, ctx))
            }
            Mode::Project(form) => (
                format!("New project in {}", form.workspace_name()),
                form.lines(inner.width, ctx),
            ),
            Mode::Browse
            | Mode::Choosing(_)
            | Mode::Deleting(_)
            | Mode::Targeting(..)
            | Mode::Wizard(_) => return,
        };
        frame.render_widget(Paragraph::new(lines), inner);
        let mut pane = Pane::new(&title).focus(focus).accent(ctx.accent());
        if let Some(hints) = hints {
            pane = pane.hints(hints.clone());
        }
        pane.render(frame, area, ctx.theme);
    }

    /// The detail pane's title: the workspace's name, or the project's.
    pub(super) fn title_of(&self, entry: Entry) -> String {
        let Some(summary) = self.summary(entry.workspace()) else {
            return String::new();
        };
        match entry {
            Entry::Workspace(_) | Entry::Overview(_) => summary.name.clone(),
            Entry::Project(_, project) => summary
                .projects
                .iter()
                .find(|held| held.project_id == project)
                .map_or_else(|| summary.name.clone(), |held| held.name.clone()),
        }
    }
}
