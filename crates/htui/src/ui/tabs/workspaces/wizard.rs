//! The add-component wizard (MOD-117 M2 D14): a component made from a kind of the catalogue, in
//! the detail pane's place, one step at a time.
//!
//! The steps are **type** (the seven [`ComponentType`]s with their kind counts; an empty type
//! says where kinds are added), **kind**, **version** (the default preselected), then
//! **services** for a kind that offers a choice of them, or **clouds** for a kind of several
//! containers (`space` ticks, one tick always kept), **name & port** (the name defaults to the
//! kind's slug, `-2`… when taken; the port field holds the first port the worker proposes, the
//! others move with it) and **preview** (the compose file the rows will generate, its new lines
//! marked `+`). `y`/`Enter` takes a step, `n`/`Esc` goes back one, and closes on the first. The
//! preview's `y` sends [`StoreRequest::AddComponent`]; the wizard stays until the
//! [`StoreReply::ComponentsChanged`] that lands its row.
//!
//! The candidate row is [`NewComponent::preview`] pushed into a copy of the held rows, so the
//! preview, the name and service checks and the store all read the same row (D2). The top line
//! says how old the catalogue is; `U` on the pick and toggle steps updates it, and the update's
//! report takes the line. Offline the catalogue cannot be read: the wizard says so and only
//! closes.

use core::cell::Cell;

use chrono::Utc;
use crossterm::event::KeyEvent;
use htui_core::compose::{COMPOSE_FILE, HTUI_DIR, compose_file, default_ports, shift_ports};
use htui_core::model::{
    COMPONENT_SPEC_FORMAT, ComponentCatalogueState, ComponentId, ComponentKind, ComponentKindId,
    ComponentPort, ComponentType, NewComponent, ProjectId, WorkspaceComponents,
};
use htui_core::store::{
    component_kind_from_newer_htui, component_name_taken, component_service_clash,
};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use similar::{ChangeTag, TextDiff};

use crate::app::{Ctx, Handled};
use crate::component_kind_settings::{READ_NAME, UPDATE_NAME};
use crate::components::ComponentsRead;
use crate::keys::{Act, Hint, HintSpec, Stack, views};
use crate::store_worker::{StoreReply, StoreRequest};
use crate::ui::kit::chips::key_line;
use crate::ui::kit::form::{Field, Form, Value};
use crate::ui::kit::list::{self, ellipsize, selection_band};
use crate::ui::kit::modal::modal_rest;
use crate::ui::kit::pane::{Focus, Pane};
use crate::ui::kit::scroll::Scroll;
use crate::ui::kit::text::wrapped;
use crate::ui::kit::wizard::{Moved, Wizard, WizardStep};
use crate::ui::tabs::settings::component_catalogue::report_line;
use crate::ui::{FieldOutcome, TextField, Theme};

use super::components::{ADD_COMPONENT, PROPOSE_COMPONENT_PORTS};

/// An empty type's note (D14).
pub(super) const NO_KIND_YET: &str = "no kind yet: add one in Settings \u{203a} Catalogue";

/// D10: the ports were checked against the stored ones only.
pub(super) const DATABASE_ONLY: &str = "checked against the database only: no folder on this box";

/// D10: the ports were checked here too.
const PROBED: &str = "free in the database and on this box";

/// While the proposal is out.
const PROPOSING: &str = "proposing free ports\u{2026}";

/// Offline, or a refused read (D5): the catalogue is not mirrored.
pub(super) const NEEDS_THE_DATABASE: &str = "the catalogue needs the database";

/// Before the kinds arrive.
const READING: &str = "reading the catalogue";

/// Neutral top line while the catalogue is still being read or is unavailable.
const CATALOGUE_LINE: &str = "component catalogue";

/// While `U`'s update runs.
const UPDATING: &str = "updating the catalogue\u{2026}";

/// While the add is out.
const ADDING: &str = "adding the component\u{2026}";

/// A port field that is not a port.
const PORT_REFUSAL: &str = "a port is a number from 1 to 65535";

/// Un-ticking the last tick.
const KEEP_ONE: &str = "at least one stays ticked";

/// A kind with no port.
const NO_PORTS: &str = "this kind publishes no port";

/// The pick steps' keys.
const PICK_HINT: HintSpec = &[
    Hint::Pair(Act::ListDown, Act::ListUp, "move"),
    Hint::One(Act::ConfirmYes, "choose"),
    Hint::One(Act::ConfirmNo, "back"),
    Hint::One(Act::WorkspacesUpdateCatalogue, "update"),
];

/// The toggle steps' keys.
const TOGGLE_HINT: HintSpec = &[
    Hint::Pair(Act::ListDown, Act::ListUp, "move"),
    Hint::One(Act::ChoiceToggle, "tick"),
    Hint::One(Act::ConfirmYes, "next"),
    Hint::One(Act::ConfirmNo, "back"),
    Hint::One(Act::WorkspacesUpdateCatalogue, "update"),
];

/// The name & port step's keys.
const FORM_HINT: HintSpec = &[
    Hint::One(Act::FormNextField, "next field"),
    Hint::One(Act::FieldSubmit, "preview"),
    Hint::One(Act::FieldCancel, "back"),
];

/// The preview's keys.
const REVIEW_HINT: HintSpec = &[
    Hint::One(Act::ConfirmYes, "add"),
    Hint::One(Act::ConfirmNo, "back"),
    Hint::Pair(Act::PaneScrollDown, Act::PaneScrollUp, "scroll"),
];

/// The preview's keys while the add is out.
const SENDING_HINT: HintSpec = &[Hint::Pair(Act::PaneScrollDown, Act::PaneScrollUp, "scroll")];

/// With no catalogue: one answer.
const CLOSE_HINT: HintSpec = &[Hint::One(Act::ConfirmNo, "close")];

/// The wizard's steps (D14).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    /// The component type.
    Type,
    /// The kind of that type.
    Kind,
    /// The image tag.
    Version,
    /// The services a kind with a services spec starts.
    Services,
    /// The containers of a kind of several (floci's clouds).
    Clouds,
    /// The name and the first host port.
    NamePort,
    /// The compose file with the component in it.
    Preview,
}

impl WizardStep for Step {
    fn label(self) -> &'static str {
        match self {
            Self::Type => "type",
            Self::Kind => "kind",
            Self::Version => "version",
            Self::Services => "services",
            Self::Clouds => "clouds",
            Self::NamePort => "name & port",
            Self::Preview => "preview",
        }
    }
}

/// What a key or a reply asks of the tab.
#[derive(Debug)]
pub(super) enum WizardOutcome {
    /// Nothing more.
    Stay,
    /// Send this request (boxed: clippy `large_enum_variant`, as `FormOutcome::Submit`).
    Send(Box<StoreRequest>),
    /// Close the wizard (back from the first step, a closed catalogue, or the add landed).
    Close,
    /// A chord the modal layer lets through (`ctrl-c`, `F1`): the shell's.
    Pass,
}

/// The kinds, as far as they are read.
#[derive(Debug, Clone)]
enum Catalogue {
    /// The `ComponentKinds` read is out.
    Reading,
    /// The kinds, in the store's order (type, name, slug).
    Read(Vec<ComponentKind>),
    /// The read was refused, with the store's message.
    Unavailable(String),
}

/// The top line's replacement once `U` answered.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Report {
    /// The update's report line.
    Ran(String),
    /// The update was refused, with why.
    Failed(String),
}

/// The add-component wizard (D14).
#[derive(Debug)]
pub(super) struct ComponentWizard {
    /// The workspace's rows when the wizard opened, kept current by later reads.
    read: ComponentsRead,
    /// `Some` for a project-only component (opened on a project row).
    project: Option<ProjectId>,
    /// The id the new row is minted under.
    id: ComponentId,
    /// The kinds.
    catalogue: Catalogue,
    /// The catalogue state, for the top line's age.
    state: Option<ComponentCatalogueState>,
    /// The steps and the current one.
    wizard: Wizard<Step>,
    /// The type step's cursor, in [`ComponentType::ALL`].
    type_at: usize,
    /// The kind step's cursor, among the type's kinds.
    kind_at: usize,
    /// The chosen kind.
    kind: Option<ComponentKindId>,
    /// The version step's cursor.
    version_at: usize,
    /// The ticks of the services or clouds step, in the spec's order.
    ticks: Vec<bool>,
    /// The toggle step's cursor.
    tick_at: usize,
    /// The name field.
    name: TextField,
    /// The first host port's field.
    port: TextField,
    /// The focused field: 0 the name, 1 the port.
    focus: usize,
    /// The kind the name was defaulted for: another kind defaults it again.
    named_for: Option<ComponentKindId>,
    /// Whether the person typed into the port field since the ports were last proposed.
    port_edited: bool,
    /// The ports last asked for (the kind's, for the chosen containers).
    wanted: Vec<ComponentPort>,
    /// The worker's proposal for `wanted`, once it answered.
    proposed: Option<Vec<ComponentPort>>,
    /// Whether the proposal skipped the ports bound on this box too (D10).
    probed: Option<bool>,
    /// The proposal is out.
    proposing: bool,
    /// The current step's refusal.
    error: Option<String>,
    /// `U`'s answer, which replaces the top line.
    report: Option<Report>,
    /// `U`'s update is out: a second `U` is ignored.
    updating: bool,
    /// The add is out: a second `y` is ignored.
    sending: bool,
    /// The preview's scroll.
    scroll: Scroll,
    /// The list steps' scroll offset, adjusted on render so the cursor stays inside the viewport.
    list_offset: Cell<usize>,
    /// The preview's lines as last drawn, so a scroll is clamped to them.
    rows: Cell<usize>,
}

impl ComponentWizard {
    /// The wizard over `read` (for `project` alone when `Some`), and the catalogue read it asks
    /// for.
    pub(super) fn new(read: ComponentsRead, project: Option<ProjectId>) -> (Self, StoreRequest) {
        let wizard = Self {
            read,
            project,
            id: ComponentId::new(),
            catalogue: Catalogue::Reading,
            state: None,
            wizard: Wizard::new(plan(None)),
            type_at: 0,
            kind_at: 0,
            kind: None,
            version_at: 0,
            ticks: Vec::new(),
            tick_at: 0,
            name: TextField::new(),
            port: TextField::new(),
            focus: 0,
            named_for: None,
            port_edited: false,
            wanted: Vec::new(),
            proposed: None,
            probed: None,
            proposing: false,
            error: None,
            report: None,
            updating: false,
            sending: false,
            scroll: Scroll::default(),
            list_offset: Cell::new(0),
            rows: Cell::new(0),
        };
        (wizard, StoreRequest::ComponentKinds)
    }

    /// The workspace the component goes into.
    pub(super) const fn workspace(&self) -> htui_core::model::WorkspaceId {
        self.read.set.workspace_id
    }

    /// The project a project-only component is for.
    pub(super) const fn project(&self) -> Option<ProjectId> {
        self.project
    }

    /// The step the wizard is on.
    pub(super) fn step(&self) -> Step {
        self.wizard.current()
    }

    /// Every kind read, in the store's order.
    fn kinds(&self) -> &[ComponentKind] {
        match &self.catalogue {
            Catalogue::Read(kinds) => kinds,
            Catalogue::Reading | Catalogue::Unavailable(_) => &[],
        }
    }

    /// The type under the type step's cursor.
    fn component_type(&self) -> ComponentType {
        ComponentType::ALL[self.type_at.min(ComponentType::ALL.len() - 1)]
    }

    /// The kinds of `ty`, in the store's order.
    fn kinds_of(&self, ty: ComponentType) -> Vec<&ComponentKind> {
        self.kinds()
            .iter()
            .filter(|kind| kind.spec.component_type == ty)
            .collect()
    }

    /// The chosen kind, while the catalogue holds it.
    fn chosen(&self) -> Option<&ComponentKind> {
        let id = self.kind?;
        self.kinds().iter().find(|kind| kind.id == id)
    }

    /// The versions the version step offers: the kind's, its default first when it is not
    /// among them.
    fn versions(kind: &ComponentKind) -> Vec<String> {
        let mut versions = kind.spec.versions.clone();
        if !versions.contains(&kind.spec.default_version) {
            versions.insert(0, kind.spec.default_version.clone());
        }
        versions
    }

    /// The chosen version.
    fn version(&self) -> Option<String> {
        let kind = self.chosen()?;
        let versions = Self::versions(kind);
        versions
            .get(self.version_at.min(versions.len().saturating_sub(1)))
            .cloned()
    }

    /// The chosen containers, in spec order: a one-container kind's one, else the ticked ones.
    fn containers(&self) -> Vec<String> {
        let Some(kind) = self.chosen() else {
            return Vec::new();
        };
        let containers = &kind.spec.containers;
        if containers.len() == 1 {
            return vec![containers[0].key.clone()];
        }
        containers
            .iter()
            .zip(&self.ticks)
            .filter(|(_, ticked)| **ticked)
            .map(|(container, _)| container.key.clone())
            .collect()
    }

    /// The chosen services, in options order; none without a services spec.
    fn services(&self) -> Vec<String> {
        let Some(offered) = self.chosen().and_then(|kind| kind.spec.services.as_ref()) else {
            return Vec::new();
        };
        offered
            .options
            .iter()
            .zip(&self.ticks)
            .filter(|(_, ticked)| **ticked)
            .map(|(option, _)| option.clone())
            .collect()
    }

    /// The toggle step's rows: the services offered, or the containers.
    fn toggle_len(&self) -> usize {
        self.ticks.len()
    }

    /// The ticks a kind starts with: its services' `defaults`, or its containers' `default_on`;
    /// the first one when none is.
    fn default_ticks(kind: &ComponentKind) -> Vec<bool> {
        let mut ticks: Vec<bool> = match &kind.spec.services {
            Some(services) => services
                .options
                .iter()
                .map(|option| services.defaults.contains(option))
                .collect(),
            None if kind.spec.containers.len() > 1 => kind
                .spec
                .containers
                .iter()
                .map(|container| container.default_on)
                .collect(),
            None => Vec::new(),
        };
        if !ticks.is_empty()
            && !ticks.iter().any(|ticked| *ticked)
            && let Some(first) = ticks.first_mut()
        {
            *first = true;
        }
        ticks
    }

    /// The name a new component of `slug` takes: `slug`, else `slug-2`, `slug-3`… the first no
    /// component of the workspace has.
    fn free_name(&self, slug: &str) -> String {
        let taken = |name: &str| self.read.set.components.iter().any(|row| row.name == name);
        if !taken(slug) {
            return slug.to_owned();
        }
        (2_u32..)
            .map(|n| format!("{slug}-{n}"))
            .find(|name| !taken(name))
            .expect("finitely many names are taken")
    }

    /// The ports the candidate publishes: the proposal (or the kind's) moved so the first is the
    /// port field's.
    fn ports(&self) -> Result<Vec<ComponentPort>, String> {
        let base = self.proposed.as_ref().unwrap_or(&self.wanted);
        if base.is_empty() {
            return Ok(Vec::new());
        }
        let first = self
            .port
            .text()
            .unwrap_or_default()
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|port| *port != 0)
            .ok_or_else(|| PORT_REFUSAL.to_owned())?;
        shift_ports(base, first)
    }

    /// The row the wizard would add, as chosen so far.
    fn candidate(&self) -> Result<NewComponent, String> {
        let kind = self
            .chosen()
            .ok_or_else(|| "choose a kind first".to_owned())?;
        Ok(NewComponent {
            id: self.id,
            workspace_id: self.workspace(),
            project_id: self.project,
            name: self.name.text().unwrap_or_default().trim().to_owned(),
            kind_id: kind.id,
            version: self.version().unwrap_or_default(),
            containers: self.containers(),
            services: self.services(),
            ports: self.ports()?,
        })
    }

    /// The held rows with `new` among them, as the store will hold them; or the first rule it
    /// breaks, in the store's words (D6).
    fn with_candidate(&self, new: &NewComponent) -> Result<WorkspaceComponents, String> {
        let kind = self
            .chosen()
            .ok_or_else(|| "choose a kind first".to_owned())?;
        if kind.spec_format > COMPONENT_SPEC_FORMAT {
            return Err(component_kind_from_newer_htui(&kind.slug, kind.spec_format));
        }
        if let Some(why) = new.refusal(&kind.spec) {
            return Err(why);
        }
        if self
            .read
            .set
            .components
            .iter()
            .any(|row| row.name == new.name)
        {
            return Err(component_name_taken(&new.name));
        }
        let mut set = self.read.set.clone();
        set.components.push(new.preview(kind, Utc::now()));
        set.components.sort_by(|a, b| a.name.cmp(&b.name));
        if let Some(service) = set.service_clash() {
            return Err(component_service_clash(&service));
        }
        Ok(set)
    }

    /// The keys of the current step.
    pub(super) fn stack(&self) -> Stack<'static> {
        if !matches!(self.catalogue, Catalogue::Read(_)) {
            return views::WORKSPACES_CONFIRM;
        }
        match self.step() {
            Step::Type | Step::Kind | Step::Version => views::WORKSPACES_WIZARD_PICK,
            Step::Services | Step::Clouds => views::WORKSPACES_WIZARD_TOGGLE,
            Step::NamePort => views::WORKSPACES_FORM,
            Step::Preview => views::WORKSPACES_WIZARD_REVIEW,
        }
    }

    /// The current step's key line.
    fn hint(&self) -> HintSpec {
        if !matches!(self.catalogue, Catalogue::Read(_)) {
            return CLOSE_HINT;
        }
        match self.step() {
            Step::Type | Step::Kind | Step::Version => PICK_HINT,
            Step::Services | Step::Clouds => TOGGLE_HINT,
            Step::NamePort => FORM_HINT,
            Step::Preview if self.sending => SENDING_HINT,
            Step::Preview => REVIEW_HINT,
        }
    }

    /// One key, through [`stack`](Self::stack).
    pub(super) fn on_key(&mut self, key: KeyEvent, ctx: &Ctx<'_>) -> WizardOutcome {
        if self.step() == Step::NamePort && matches!(self.catalogue, Catalogue::Read(_)) {
            return self.field_key(key, ctx);
        }
        let stack = self.stack();
        let pressed = ctx.pressed(&key);
        let Some(act) = ctx.keys().actions(stack, pressed).first().copied() else {
            return rest(stack, pressed);
        };
        if !matches!(self.catalogue, Catalogue::Read(_)) {
            // Reading or refused: the only answer closes.
            return match act {
                Act::ConfirmNo => WizardOutcome::Close,
                Act::ConfirmYes if matches!(self.catalogue, Catalogue::Unavailable(_)) => {
                    WizardOutcome::Close
                }
                _ => WizardOutcome::Stay,
            };
        }
        match act {
            Act::ListDown => self.move_cursor(1),
            Act::ListUp => self.move_cursor(-1),
            Act::ChoiceToggle => self.toggle(),
            Act::WorkspacesUpdateCatalogue => return self.update(),
            Act::ConfirmYes => return self.take(),
            Act::ConfirmNo => return self.back(),
            Act::PaneScrollDown | Act::PaneScrollUp | Act::PanePageDown | Act::PanePageUp => {
                let _ = self.scroll.apply(act, self.rows.get());
            }
            _ => return rest(stack, pressed),
        }
        WizardOutcome::Stay
    }

    /// A bracketed paste into the focused field of the name & port step; dropped elsewhere.
    pub(super) fn on_paste(&mut self, text: &str) {
        if self.step() != Step::NamePort {
            return;
        }
        let field = self.field_mut();
        if field.on_paste(text) {
            self.edited();
        }
    }

    /// The focused field.
    const fn field_mut(&mut self) -> &mut TextField {
        if self.focus == 0 {
            &mut self.name
        } else {
            &mut self.port
        }
    }

    /// The focused field changed: its refusal goes, and a typed port is the person's.
    fn edited(&mut self) {
        self.error = None;
        if self.focus == 1 {
            self.port_edited = true;
        }
    }

    /// A key on the name & port step, through [`views::WORKSPACES_FORM`].
    fn field_key(&mut self, key: KeyEvent, ctx: &Ctx<'_>) -> WizardOutcome {
        let before = self.field_mut().text().unwrap_or_default().to_owned();
        match self.field_mut().on_key(key) {
            FieldOutcome::Consumed => {
                if self.field_mut().text().unwrap_or_default() != before {
                    self.edited();
                }
                WizardOutcome::Stay
            }
            FieldOutcome::Submit => self.take(),
            FieldOutcome::Cancel => self.back(),
            FieldOutcome::Pass => {
                let stack = views::WORKSPACES_FORM;
                let pressed = ctx.pressed(&key);
                match ctx.keys().actions(stack, pressed).first() {
                    Some(Act::FormNextField | Act::FormPrevField) => {
                        self.focus = 1 - self.focus;
                        WizardOutcome::Stay
                    }
                    _ => rest(stack, pressed),
                }
            }
        }
    }

    /// `j`/`k` on a pick or toggle step, clamped to its rows.
    fn move_cursor(&mut self, delta: isize) {
        let (cursor, len) = match self.step() {
            Step::Type => (&mut self.type_at, ComponentType::ALL.len()),
            Step::Kind => {
                let len = self.kinds_of(self.component_type()).len();
                (&mut self.kind_at, len)
            }
            Step::Version => {
                let len = self.chosen().map_or(0, |kind| Self::versions(kind).len());
                (&mut self.version_at, len)
            }
            Step::Services | Step::Clouds => {
                let len = self.toggle_len();
                (&mut self.tick_at, len)
            }
            Step::NamePort | Step::Preview => return,
        };
        let last = len.saturating_sub(1);
        *cursor = (*cursor).min(last).saturating_add_signed(delta).min(last);
        self.error = None;
    }

    /// `space` on a toggle step: the row's tick flips, but the last tick stays.
    fn toggle(&mut self) {
        let at = self.tick_at.min(self.ticks.len().saturating_sub(1));
        let Some(ticked) = self.ticks.get(at).copied() else {
            return;
        };
        if ticked && self.ticks.iter().filter(|each| **each).count() == 1 {
            self.error = Some(KEEP_ONE.to_owned());
            return;
        }
        self.ticks[at] = !ticked;
        self.error = None;
    }

    /// `U`: one update at a time; a second is ignored until the first answers.
    fn update(&mut self) -> WizardOutcome {
        if self.updating {
            return WizardOutcome::Stay;
        }
        self.updating = true;
        WizardOutcome::Send(Box::new(StoreRequest::UpdateComponentCatalogue))
    }

    /// `n`/`Esc`: the step before, or close on the first; ignored while the add is out.
    fn back(&mut self) -> WizardOutcome {
        if self.sending {
            return WizardOutcome::Stay;
        }
        self.error = None;
        self.list_offset.set(0);
        match self.wizard.back() {
            Moved::Closed => WizardOutcome::Close,
            Moved::Step | Moved::Done => WizardOutcome::Stay,
        }
    }

    /// `y`/`Enter`: the current step's choice taken, and the next step; on the preview, the add.
    fn take(&mut self) -> WizardOutcome {
        self.error = None;
        match self.step() {
            Step::Type => {
                if self.kinds_of(self.component_type()).is_empty() {
                    self.error = Some(NO_KIND_YET.to_owned());
                    return WizardOutcome::Stay;
                }
                let kinds = self.kinds_of(self.component_type());
                if !self
                    .kind
                    .is_some_and(|id| kinds.iter().any(|kind| kind.id == id))
                {
                    self.kind_at = 0;
                    self.kind = None;
                    self.wizard.replan(plan(None));
                }
            }
            Step::Kind => {
                let kinds = self.kinds_of(self.component_type());
                let Some(kind) = kinds.get(self.kind_at.min(kinds.len().saturating_sub(1))) else {
                    return WizardOutcome::Stay;
                };
                if kind.spec_format > COMPONENT_SPEC_FORMAT {
                    self.error = Some(component_kind_from_newer_htui(&kind.slug, kind.spec_format));
                    return WizardOutcome::Stay;
                }
                let kind = (*kind).clone();
                self.choose_kind(&kind);
            }
            Step::Version | Step::Services | Step::Clouds => {}
            Step::NamePort => match self.candidate().and_then(|new| self.with_candidate(&new)) {
                Ok(_) => self.scroll.reset(),
                Err(why) => {
                    self.error = Some(why);
                    return WizardOutcome::Stay;
                }
            },
            Step::Preview => return self.send(),
        }
        let _ = self.wizard.advance();
        self.list_offset.set(0);
        if self.step() == Step::NamePort {
            return self.enter_name_port();
        }
        WizardOutcome::Stay
    }

    /// The kind step's choice: a new kind starts from its default version and ticks, and its
    /// steps replace the plan's.
    fn choose_kind(&mut self, kind: &ComponentKind) {
        if self.kind != Some(kind.id) {
            self.kind = Some(kind.id);
            self.version_at = Self::versions(kind)
                .iter()
                .position(|version| *version == kind.spec.default_version)
                .unwrap_or(0);
            self.ticks = Self::default_ticks(kind);
            self.tick_at = 0;
        }
        self.wizard.replan(plan(Some(kind)));
    }

    /// Into the name & port step: the name defaulted for a new kind, and the ports proposed when
    /// the chosen containers' ports are not the ones last asked for (D10).
    fn enter_name_port(&mut self) -> WizardOutcome {
        let Some(kind) = self.chosen() else {
            return WizardOutcome::Stay;
        };
        let (id, slug) = (kind.id, kind.slug.clone());
        let wanted = default_ports(&kind.spec, &self.containers());
        if self.named_for != Some(id) {
            self.named_for = Some(id);
            self.name = TextField::with_text(&self.free_name(&slug));
            self.focus = 0;
        }
        if wanted == self.wanted && (wanted.is_empty() || self.proposed.is_some() || self.proposing)
        {
            return WizardOutcome::Stay;
        }
        self.port = TextField::with_text(
            &wanted
                .first()
                .map(|port| port.host.to_string())
                .unwrap_or_default(),
        );
        self.port_edited = false;
        self.wanted.clone_from(&wanted);
        self.proposed = None;
        self.probed = None;
        if wanted.is_empty() {
            self.proposing = false;
            return WizardOutcome::Stay;
        }
        self.proposing = true;
        WizardOutcome::Send(Box::new(StoreRequest::ProposeComponentPorts {
            workspace: self.workspace(),
            wanted,
        }))
    }

    /// The preview's `y`: the add, checked once more against the rows held now.
    fn send(&mut self) -> WizardOutcome {
        if self.sending {
            return WizardOutcome::Stay;
        }
        match self
            .candidate()
            .and_then(|new| self.with_candidate(&new).map(|_| new))
        {
            Ok(new) => {
                self.sending = true;
                WizardOutcome::Send(Box::new(StoreRequest::AddComponent { new: Box::new(new) }))
            }
            Err(why) => {
                self.error = Some(why);
                WizardOutcome::Stay
            }
        }
    }

    /// A reply the tab hands over (D12, D14).
    pub(super) fn on_reply(&mut self, reply: &StoreReply) -> WizardOutcome {
        match reply {
            StoreReply::ComponentKinds { kinds, state } => {
                self.catalogue = Catalogue::Read(kinds.clone());
                self.state.clone_from(state);
                self.reconcile();
            }
            StoreReply::ComponentCatalogueUpdated(report) => {
                self.updating = false;
                self.report = Some(Report::Ran(report_line(report)));
                return WizardOutcome::Send(Box::new(StoreRequest::ComponentKinds));
            }
            StoreReply::ComponentPortsProposed { ports, probed } => {
                let pairs = |ports: &[ComponentPort]| -> Vec<(String, String)> {
                    ports
                        .iter()
                        .map(|port| (port.container.clone(), port.port.clone()))
                        .collect()
                };
                if self.proposing && pairs(ports) == pairs(&self.wanted) {
                    self.proposing = false;
                    self.probed = Some(*probed);
                    if !self.port_edited
                        && let Some(first) = ports.first()
                    {
                        self.port = TextField::with_text(&first.host.to_string());
                    }
                    self.proposed = Some(ports.clone());
                }
            }
            StoreReply::ComponentsChanged(change) => {
                if change.landed == Some(self.id) {
                    return WizardOutcome::Close;
                }
                if change.read.set.workspace_id == self.workspace() {
                    self.read = change.read.clone();
                }
            }
            StoreReply::WorkspaceComponents(read) if read.set.workspace_id == self.workspace() => {
                self.read = (**read).clone();
            }
            StoreReply::Failed { request, message } => match *request {
                READ_NAME => self.catalogue = Catalogue::Unavailable(message.clone()),
                UPDATE_NAME => {
                    self.updating = false;
                    self.report = Some(Report::Failed(message.clone()));
                }
                PROPOSE_COMPONENT_PORTS => {
                    self.proposing = false;
                    self.error = Some(message.clone());
                }
                ADD_COMPONENT => {
                    self.sending = false;
                    self.error = Some(message.clone());
                }
                _ => {}
            },
            _ => {}
        }
        WizardOutcome::Stay
    }

    /// A fresh catalogue: the chosen kind is kept when it is still there (its ticks follow a
    /// changed spec), else the wizard falls back to the kind step; the cursors are clamped.
    fn reconcile(&mut self) {
        let chosen = self.chosen().cloned();
        match chosen {
            Some(kind) => {
                if self.ticks.len() != Self::default_ticks(&kind).len() {
                    self.ticks = Self::default_ticks(&kind);
                    self.tick_at = 0;
                }
                self.version_at = self
                    .version_at
                    .min(Self::versions(&kind).len().saturating_sub(1));
                self.wizard.replan(plan(Some(&kind)));
            }
            None => {
                self.kind = None;
                self.named_for = None;
                self.wizard.replan(plan(None));
                if matches!(self.step(), Step::Version | Step::NamePort | Step::Preview) {
                    // Its kind is gone: back to the kinds.
                    while self.step() != Step::Kind && self.wizard.back() == Moved::Step {}
                }
            }
        }
        let len = self.kinds_of(self.component_type()).len();
        self.kind_at = self.kind_at.min(len.saturating_sub(1));
        self.list_offset.set(0);
    }

    /// The top line (D14): neutral until the catalogue is read, then the catalogue's age and `U`
    /// (or the update's report), wrapped to `width`.
    fn top_lines(&self, width: u16, ctx: &Ctx<'_>) -> Vec<Line<'static>> {
        let theme = ctx.theme;
        if !matches!(self.catalogue, Catalogue::Read(_)) {
            return sentence(CATALOGUE_LINE, width, theme.dim);
        }
        match (&self.report, self.updating) {
            (_, true) => sentence(UPDATING, width, theme.dim),
            (Some(Report::Ran(line)), false) => sentence(line, width, theme.dim),
            (Some(Report::Failed(why)), false) => {
                sentence(&format!("the update failed: {why}"), width, theme.error)
            }
            (None, false) => {
                let age = self.state.as_ref().map_or_else(
                    || "catalogue not applied yet".to_owned(),
                    |state| format!("catalogue updated {}", state.updated_ago(Utc::now())),
                );
                let mut spans = vec![Span::styled(age, theme.dim)];
                if let Some(label) = ctx
                    .keys()
                    .label(self.stack(), Act::WorkspacesUpdateCatalogue)
                {
                    spans.push(Span::styled(" \u{b7} ", theme.dim));
                    spans.push(Span::styled(label, theme.key));
                    spans.push(Span::styled(" update", theme.dim));
                }
                vec![ellipsize(Line::from(spans), width)]
            }
        }
    }

    /// The top line, the crumbs (folded when the pane is narrow) and a blank: drawn above every
    /// step.
    fn header(&self, width: u16, ctx: &Ctx<'_>) -> Vec<Line<'static>> {
        let mut lines = self.top_lines(width, ctx);
        lines.extend(self.wizard.crumb_lines(ctx.theme, ctx.accent(), width));
        lines.push(Line::default());
        lines
    }

    /// One row of a pick or toggle step, banded when selected.
    fn row(text: Line<'static>, selected: bool, width: u16, theme: &Theme) -> Line<'static> {
        if selected {
            selection_band(text, width, theme)
        } else {
            ellipsize(text, width)
        }
    }

    /// The current step's lines, `width` cells wide, and the selected row's line index on list
    /// steps so the viewport scrolls with it.
    fn body_with_selection(
        &self,
        width: u16,
        ctx: &Ctx<'_>,
    ) -> (Vec<Line<'static>>, Option<usize>) {
        let theme = ctx.theme;
        match &self.catalogue {
            Catalogue::Reading => return (vec![Line::styled(READING, theme.dim)], None),
            Catalogue::Unavailable(message) => {
                return (
                    sentence(
                        &format!("{NEEDS_THE_DATABASE}: {message}"),
                        width,
                        theme.error,
                    ),
                    None,
                );
            }
            Catalogue::Read(_) => {}
        }
        match self.step() {
            Step::Type => {
                let mut lines = Vec::new();
                let mut selected = 0;
                for (at, ty) in ComponentType::ALL.iter().enumerate() {
                    if at == self.type_at {
                        selected = lines.len();
                    }
                    let count = self.kinds_of(*ty).len();
                    let style = if count == 0 { theme.dim } else { theme.base };
                    let text = Line::styled(format!("{} ({count})", ty.label()), style);
                    lines.push(Self::row(text, at == self.type_at, width, theme));
                    if count == 0 {
                        // Under the row, indented, whole: what to do about an empty type.
                        lines.extend(
                            wrapped(NO_KIND_YET, usize::from(width.saturating_sub(2)).max(1))
                                .into_iter()
                                .map(|line| Line::styled(format!("  {line}"), theme.dim)),
                        );
                    }
                }
                (lines, Some(selected))
            }
            Step::Kind => {
                let kinds = self.kinds_of(self.component_type());
                let mut lines = vec![Line::styled(self.component_type().label(), theme.title)];
                let at_selected = self.kind_at.min(kinds.len().saturating_sub(1));
                lines.extend(kinds.iter().enumerate().map(|(at, kind)| {
                    Self::row(
                        Line::styled(kind_line(kind), theme.base),
                        at == at_selected,
                        width,
                        theme,
                    )
                }));
                let selected = (!kinds.is_empty()).then_some(1 + at_selected);
                (lines, selected)
            }
            Step::Version => {
                let Some(kind) = self.chosen() else {
                    return (Vec::new(), None);
                };
                let versions = Self::versions(kind);
                let at_selected = self.version_at.min(versions.len().saturating_sub(1));
                let selected = (!versions.is_empty()).then_some(at_selected);
                let lines = versions
                    .into_iter()
                    .enumerate()
                    .map(|(at, version)| {
                        let text = if version == kind.spec.default_version {
                            format!("{version} \u{b7} default")
                        } else {
                            version
                        };
                        Self::row(
                            Line::styled(text, theme.base),
                            at == at_selected,
                            width,
                            theme,
                        )
                    })
                    .collect();
                (lines, selected)
            }
            Step::Services | Step::Clouds => {
                let lines = self.toggle_lines(width, theme);
                let selected =
                    (!lines.is_empty()).then_some(self.tick_at.min(lines.len().saturating_sub(1)));
                (lines, selected)
            }
            Step::NamePort => (self.name_port_lines(width, ctx), None),
            Step::Preview => (self.preview_body(width, theme), None),
        }
    }

    /// The services or clouds step's rows, each with its tick.
    fn toggle_lines(&self, width: u16, theme: &Theme) -> Vec<Line<'static>> {
        let Some(kind) = self.chosen() else {
            return Vec::new();
        };
        let texts: Vec<String> = match &kind.spec.services {
            Some(services) => services.options.clone(),
            None => kind
                .spec
                .containers
                .iter()
                .map(|container| {
                    let mut parts = vec![container.label.clone(), container.image.clone()];
                    if let Some(port) = container.ports.first() {
                        parts.push(format!(":{}", port.host));
                    }
                    if !container.serves.is_empty() {
                        parts.push(container.serves.join(", "));
                    }
                    parts.join(" \u{b7} ")
                })
                .collect(),
        };
        texts
            .into_iter()
            .zip(&self.ticks)
            .enumerate()
            .map(|(at, (text, ticked))| {
                let tick = if *ticked { "[x] " } else { "[ ] " };
                Self::row(
                    Line::styled(format!("{tick}{text}"), theme.base),
                    at == self.tick_at,
                    width,
                    theme,
                )
            })
            .collect()
    }

    /// The name & port step: the two fields, what the ports were checked against, and every
    /// port with where it lands.
    fn name_port_lines(&self, width: u16, ctx: &Ctx<'_>) -> Vec<Line<'static>> {
        let theme = ctx.theme;
        let moving = match self.ports() {
            Ok(ports) if ports.len() > 1 => {
                let rest: Vec<String> = ports[1..]
                    .iter()
                    .map(|port| format!("{} of {} on {}", port.port, port.container, port.host))
                    .collect();
                format!("the others move with it: {}", rest.join(", "))
            }
            _ => String::new(),
        };
        let mut port = Field::new("port", Value::Text(&self.port));
        if !moving.is_empty() {
            port = port.help(moving);
        }
        let form = Form::new()
            .field(Field::new("name", Value::Text(&self.name)))
            .field(port)
            .focus(self.focus)
            .editing(true);
        let mut lines = form.lines(width, ctx.accent(), theme);
        lines.push(Line::default());
        let checked = if self.wanted.is_empty() {
            NO_PORTS
        } else if self.proposing {
            PROPOSING
        } else {
            match self.probed {
                Some(false) => DATABASE_ONLY,
                Some(true) => PROBED,
                None => "",
            }
        };
        lines.extend(
            wrapped(checked, usize::from(width).max(1))
                .into_iter()
                .map(|line| Line::styled(line, theme.dim)),
        );
        lines
    }

    /// The compose file the rows would generate with the candidate, diffed against the file
    /// they generate now: `+` on each new line.
    fn preview_body(&self, width: u16, theme: &Theme) -> Vec<Line<'static>> {
        let mut lines = vec![Line::styled(
            format!("{HTUI_DIR}/{COMPOSE_FILE}"),
            theme.title,
        )];
        let next = self
            .candidate()
            .and_then(|new| self.with_candidate(&new))
            .and_then(|set| compose_file(&set));
        match next {
            Ok(Some(next)) => {
                let current = compose_file(&self.read.set).ok().flatten();
                lines.extend(preview_lines(current.as_deref(), &next).into_iter().map(
                    |(added, text)| {
                        if added {
                            Line::styled(format!("+ {text}"), theme.added)
                        } else {
                            Line::styled(format!("  {text}"), theme.dim)
                        }
                    },
                ));
            }
            Ok(None) => {}
            Err(why) => lines.extend(sentence(&why, width, theme.error)),
        }
        if self.sending {
            lines.push(Line::default());
            lines.push(Line::styled(ADDING, theme.dim));
        }
        lines
    }

    /// The step's refusal, wrapped to `width`; none without one.
    fn error_lines(&self, width: u16, theme: &Theme) -> Vec<Line<'static>> {
        self.error
            .as_deref()
            .map_or_else(Vec::new, |why| sentence(why, width, theme.error))
    }

    /// Every line the wizard draws, top to bottom (the tests' reading of a frame).
    #[cfg(test)]
    fn lines(&self, width: u16, ctx: &Ctx<'_>) -> Vec<Line<'static>> {
        let mut lines = self.header(width, ctx);
        lines.extend(self.body_with_selection(width, ctx).0);
        lines.extend(self.error_lines(width, ctx.theme));
        lines
    }

    /// The wizard's pane in `area`: titled for where the component goes, its keys on its border,
    /// the header on top, the step under it (scrolled on the preview and list steps), the error
    /// line last.
    pub(super) fn render(&self, frame: &mut Frame<'_>, area: Rect, focus: Focus, ctx: &Ctx<'_>) {
        let theme = ctx.theme;
        let inner = Pane::inner(area);
        let header: Vec<Line<'static>> = self
            .header(inner.width, ctx)
            .into_iter()
            .map(|line| ellipsize(line, inner.width))
            .collect();
        let error = self.error_lines(inner.width, theme);
        let top = u16::try_from(header.len())
            .unwrap_or(u16::MAX)
            .min(inner.height);
        let bottom = u16::try_from(error.len())
            .unwrap_or(u16::MAX)
            .min(inner.height - top);
        let body_area = Rect {
            y: inner.y + top,
            height: inner.height - top - bottom,
            ..inner
        };
        frame.render_widget(
            Paragraph::new(header),
            Rect {
                height: top,
                ..inner
            },
        );
        let (body, selected) = self.body_with_selection(inner.width, ctx);
        let total = body.len();
        self.rows.set(total);
        let height = usize::from(body_area.height);
        let offset = if self.step() == Step::Preview {
            self.scroll.skip().min(total.saturating_sub(1))
        } else if let Some(target) = selected {
            let target = if self.step() == Step::Kind && self.kind_at == 0 && height > 1 {
                0
            } else {
                target
            };
            let next = list::scroll_into_view(target, self.list_offset.get(), height, total);
            self.list_offset.set(next);
            next
        } else {
            0
        };
        frame.render_widget(
            Paragraph::new(body).scroll((u16::try_from(offset).unwrap_or(u16::MAX), 0)),
            body_area,
        );
        if !error.is_empty() {
            frame.render_widget(
                Paragraph::new(error),
                Rect {
                    y: body_area.y + body_area.height,
                    height: bottom,
                    ..inner
                },
            );
        }
        let title = self.title();
        let mut pane = Pane::new(&title).focus(focus).accent(ctx.accent());
        if self.step() == Step::Preview || selected.is_some() {
            pane = pane.scrollbar(total, offset).scrollbar_span(body_area);
        }
        if let Some(hints) = key_line(ctx.keys().hint(self.stack(), self.hint()), theme) {
            pane = pane.hints(hints);
        }
        pane.render(frame, area, theme);
    }

    /// The pane's title: the workspace, and the project a project-only component is for.
    fn title(&self) -> String {
        let set = &self.read.set;
        match self
            .project
            .and_then(|id| set.projects.iter().find(|p| p.id == id))
        {
            Some(project) => format!(
                "Add component to {} \u{b7} only {}",
                set.workspace_slug, project.slug
            ),
            None => format!("Add component to {}", set.workspace_slug),
        }
    }
}

/// `text` wrapped to `width` cells, each line in `style`.
fn sentence(text: &str, width: u16, style: Style) -> Vec<Line<'static>> {
    wrapped(text, usize::from(width).max(1))
        .into_iter()
        .map(|line| Line::styled(line, style))
        .collect()
}

/// The steps for `kind` (D14): services for a kind with a services spec, clouds for one of
/// several containers, neither otherwise; before a kind is chosen, neither.
fn plan(kind: Option<&ComponentKind>) -> Vec<Step> {
    let mut steps = vec![Step::Type, Step::Kind, Step::Version];
    if let Some(kind) = kind {
        if kind.spec.services.is_some() {
            steps.push(Step::Services);
        } else if kind.spec.containers.len() > 1 {
            steps.push(Step::Clouds);
        }
    }
    steps.extend([Step::NamePort, Step::Preview]);
    steps
}

/// A kind's row (D14): `Name · slug · image:default · :port`.
fn kind_line(kind: &ComponentKind) -> String {
    let spec = &kind.spec;
    let mut parts = vec![spec.name.clone(), kind.slug.clone()];
    if let Some(container) = spec.containers.first() {
        parts.push(format!("{}:{}", container.image, spec.default_version));
        if let Some(port) = container.ports.first() {
            parts.push(format!(":{}", port.host));
        }
    }
    parts.join(" \u{b7} ")
}

/// `next`'s lines against `current`'s (none: every line is new), `true` on each line `next` adds;
/// the lines it drops are not shown.
fn preview_lines(current: Option<&str>, next: &str) -> Vec<(bool, String)> {
    TextDiff::from_lines(current.unwrap_or_default(), next)
        .iter_all_changes()
        .filter(|change| change.tag() != ChangeTag::Delete)
        .map(|change| {
            (
                change.tag() == ChangeTag::Insert,
                change.value().trim_end_matches('\n').to_owned(),
            )
        })
        .collect()
}

/// A chord no act of `stack` took: the shell's when the modal layer lets it through.
fn rest(stack: Stack<'static>, pressed: crate::keys::KeyChord) -> WizardOutcome {
    match modal_rest(stack, pressed) {
        Handled::Pass => WizardOutcome::Pass,
        Handled::Consumed => WizardOutcome::Stay,
    }
}

#[cfg(test)]
mod tests {
    use htui_core::fixtures::ids;
    use htui_core::model::{
        CatalogueMergeOutcome, CatalogueSourceUsed, CatalogueUpdateReport, Component, ProjectUse,
        Scope,
    };
    use htui_core::store::{ComponentKindStore as _, ComponentStore as _, MemStore};

    use super::*;
    use crate::app::{Emit, TopBarState};
    use crate::components::{ComponentsChange, FilesOutcome};
    use crate::keys::{KeyChord, Keys};
    use crate::store_worker::Origin;
    use crate::ui::tabs::WorkspacesTab;

    /// What a [`Ctx`] borrows, owned.
    struct Bench {
        scope: Scope,
        top_bar: TopBarState,
        keys: Keys,
        theme: Theme,
        emit: Emit,
    }

    impl Bench {
        async fn new() -> Self {
            let workspaces = MemStore::demo().workspaces().await.expect("a memory read");
            Self {
                scope: Scope::from_workspace(&workspaces[0]),
                top_bar: TopBarState::default(),
                keys: Keys::compiled().clone(),
                theme: Theme::default(),
                emit: Emit::default(),
            }
        }

        fn ctx(&self) -> Ctx<'_> {
            Ctx::new(
                &self.scope,
                &[],
                &self.top_bar,
                &self.keys,
                &self.theme,
                Origin::Tab(WorkspacesTab::ID),
                &self.emit,
            )
        }

        /// One chord to the wizard.
        fn key(&self, wizard: &mut ComponentWizard, chord: &str) -> WizardOutcome {
            let _ = self.emit.take();
            let parsed = KeyChord::parse(chord).expect("a chord");
            wizard.on_key(parsed.to_event(), &self.ctx())
        }

        /// The wizard's lines, as text.
        fn text(&self, wizard: &ComponentWizard) -> Vec<String> {
            wizard
                .lines(100, &self.ctx())
                .iter()
                .map(|line| {
                    line.spans
                        .iter()
                        .map(|span| span.content.as_ref())
                        .collect::<String>()
                        .trim_end()
                        .to_owned()
                })
                .collect()
        }
    }

    /// The demo's Platform components, with the rows `store` holds.
    async fn platform(store: &MemStore) -> ComponentsRead {
        ComponentsRead {
            set: store
                .workspace_components(ids::WORKSPACE_PLATFORM)
                .await
                .expect("a memory read"),
            folder: None,
            files: FilesOutcome::NoFolder(None),
        }
    }

    /// The demo's kinds and catalogue state.
    async fn catalogue(store: &MemStore) -> StoreReply {
        StoreReply::ComponentKinds {
            kinds: store.component_kinds().await.expect("a memory read"),
            state: store
                .component_catalogue_state()
                .await
                .expect("a memory read"),
        }
    }

    /// A wizard over Platform (for `project` when `Some`), the demo's kinds delivered.
    async fn opened(store: &MemStore, project: Option<ProjectId>) -> ComponentWizard {
        let (mut wizard, asked) = ComponentWizard::new(platform(store).await, project);
        assert!(matches!(asked, StoreRequest::ComponentKinds), "{asked:?}");
        let _ = wizard.on_reply(&catalogue(store).await);
        wizard
    }

    /// The bundled kind `slug`.
    async fn kind(store: &MemStore, slug: &str) -> ComponentKind {
        store
            .component_kinds()
            .await
            .expect("a memory read")
            .into_iter()
            .find(|kind| kind.slug == slug)
            .unwrap_or_else(|| panic!("`{slug}` is bundled"))
    }

    /// From the type step, `j` to `slug`'s type and kind, each taken; the version step is next.
    async fn to_kind(bench: &Bench, wizard: &mut ComponentWizard, store: &MemStore, slug: &str) {
        let target = kind(store, slug).await;
        assert_eq!(wizard.step(), Step::Type);
        while wizard.component_type() != target.spec.component_type {
            let _ = bench.key(wizard, "j");
        }
        let _ = bench.key(wizard, "enter");
        assert_eq!(wizard.step(), Step::Kind);
        while wizard.kinds_of(wizard.component_type())[wizard.kind_at].slug != slug {
            let _ = bench.key(wizard, "j");
        }
        let _ = bench.key(wizard, "enter");
        assert_eq!(wizard.step(), Step::Version, "{:?}", wizard.error);
    }

    /// The proposal for what the wizard asked, on the kind's own ports.
    fn proposed(outcome: &WizardOutcome, probed: bool) -> StoreReply {
        let WizardOutcome::Send(request) = outcome else {
            panic!("the ports are proposed: {outcome:?}");
        };
        let StoreRequest::ProposeComponentPorts { wanted, .. } = request.as_ref() else {
            panic!("the ports are proposed: {outcome:?}");
        };
        StoreReply::ComponentPortsProposed {
            ports: wanted.clone(),
            probed,
        }
    }

    /// Postgres taken through to the name & port step, its ports proposed.
    async fn postgres_named(
        bench: &Bench,
        store: &MemStore,
        project: Option<ProjectId>,
    ) -> ComponentWizard {
        let mut wizard = opened(store, project).await;
        to_kind(bench, &mut wizard, store, "postgres").await;
        let outcome = bench.key(&mut wizard, "enter");
        assert_eq!(wizard.step(), Step::NamePort);
        let _ = wizard.on_reply(&proposed(&outcome, true));
        wizard
    }

    /// A row of `slug` named `name` in Platform, on ports from `host`.
    async fn stored(store: &MemStore, slug: &str, name: &str, host: u16) -> Component {
        let kind = kind(store, slug).await;
        let containers = vec![kind.spec.containers[0].key.clone()];
        let mut ports = default_ports(&kind.spec, &containers);
        ports = shift_ports(&ports, host).expect("a port");
        store
            .add_component(NewComponent {
                id: ComponentId::new(),
                workspace_id: ids::WORKSPACE_PLATFORM,
                project_id: None,
                name: name.to_owned(),
                kind_id: kind.id,
                version: kind.spec.default_version.clone(),
                containers,
                services: Vec::new(),
                ports,
            })
            .await
            .expect("the row is added")
    }

    #[tokio::test]
    async fn postgres_skips_services_and_clouds() {
        let store = MemStore::demo();
        let bench = Bench::new().await;
        let mut wizard = opened(&store, None).await;
        to_kind(&bench, &mut wizard, &store, "postgres").await;
        assert_eq!(
            wizard.wizard.steps(),
            [
                Step::Type,
                Step::Kind,
                Step::Version,
                Step::NamePort,
                Step::Preview
            ]
        );
        assert_eq!(wizard.version().as_deref(), Some("18"), "the default");
        let outcome = bench.key(&mut wizard, "enter");
        assert_eq!(wizard.step(), Step::NamePort);
        let WizardOutcome::Send(request) = outcome else {
            panic!("{outcome:?}");
        };
        let StoreRequest::ProposeComponentPorts { workspace, wanted } = *request else {
            panic!("the ports are proposed");
        };
        assert_eq!(workspace, ids::WORKSPACE_PLATFORM);
        assert_eq!(
            wanted.iter().map(|port| port.host).collect::<Vec<_>>(),
            [5432]
        );
        assert_eq!(wizard.containers(), ["main"]);
        assert!(wizard.services().is_empty());
    }

    #[tokio::test]
    async fn localstack_offers_its_services_with_defaults() {
        let store = MemStore::demo();
        let bench = Bench::new().await;
        let mut wizard = opened(&store, None).await;
        to_kind(&bench, &mut wizard, &store, "localstack").await;
        let _ = bench.key(&mut wizard, "enter");
        assert_eq!(wizard.step(), Step::Services);
        assert!(!wizard.wizard.steps().contains(&Step::Clouds));
        assert_eq!(wizard.services(), ["s3", "sqs"]);
        let text = bench.text(&wizard);
        assert!(
            text.iter().any(|line| line.ends_with("[x] s3")),
            "{text:#?}"
        );
        assert!(
            text.iter().any(|line| line.ends_with("[ ] sns")),
            "{text:#?}"
        );
        // `space` ticks `dynamodb` (the fourth), in options order.
        for _ in 0..3 {
            let _ = bench.key(&mut wizard, "j");
        }
        let _ = bench.key(&mut wizard, "space");
        assert_eq!(wizard.services(), ["s3", "sqs", "dynamodb"]);
    }

    #[tokio::test]
    async fn floci_ticks_aws_and_console_and_keeps_one() {
        let store = MemStore::demo();
        let bench = Bench::new().await;
        let mut wizard = opened(&store, None).await;
        to_kind(&bench, &mut wizard, &store, "floci").await;
        let _ = bench.key(&mut wizard, "enter");
        assert_eq!(wizard.step(), Step::Clouds);
        assert_eq!(wizard.containers(), ["aws", "ui"]);
        let text = bench.text(&wizard).join("\n");
        assert!(
            text.contains("[x] AWS \u{b7} floci/floci \u{b7} :4566"),
            "{text}"
        );
        // AWS off: the console alone; the console off too is refused.
        let _ = bench.key(&mut wizard, "space");
        assert_eq!(wizard.containers(), ["ui"]);
        for _ in 0..4 {
            let _ = bench.key(&mut wizard, "j");
        }
        let _ = bench.key(&mut wizard, "space");
        assert_eq!(wizard.containers(), ["ui"], "one stays ticked");
        assert_eq!(wizard.error.as_deref(), Some(KEEP_ONE));
        assert_eq!(wizard.step(), Step::Clouds);
    }

    #[tokio::test]
    async fn the_name_defaults_to_the_slug_and_avoids_taken_ones() {
        let store = MemStore::demo();
        let bench = Bench::new().await;
        let wizard = postgres_named(&bench, &store, None).await;
        assert_eq!(wizard.name.text(), Some("postgres"));

        stored(&store, "postgres", "postgres", 6000).await;
        stored(&store, "postgres", "postgres-2", 6001).await;
        let wizard = postgres_named(&bench, &store, None).await;
        assert_eq!(wizard.name.text(), Some("postgres-3"));
    }

    #[tokio::test]
    async fn editing_the_port_moves_the_others_together() {
        let store = MemStore::demo();
        let bench = Bench::new().await;
        let mut wizard = opened(&store, None).await;
        to_kind(&bench, &mut wizard, &store, "floci").await;
        let _ = bench.key(&mut wizard, "enter");
        let outcome = bench.key(&mut wizard, "enter");
        assert_eq!(wizard.step(), Step::NamePort);
        let reply = proposed(&outcome, true);
        let StoreReply::ComponentPortsProposed { ports, .. } = &reply else {
            unreachable!()
        };
        let hosts: Vec<u16> = ports.iter().map(|port| port.host).collect();
        assert!(hosts.len() > 1, "{hosts:?}");
        let _ = wizard.on_reply(&reply);
        assert_eq!(wizard.port.text(), Some(hosts[0].to_string().as_str()));
        // The port field: cleared, then 7000.
        let _ = bench.key(&mut wizard, "tab");
        for _ in 0..hosts[0].to_string().len() {
            let _ = bench.key(&mut wizard, "backspace");
        }
        for c in "7000".chars() {
            let _ = bench.key(&mut wizard, &c.to_string());
        }
        let moved: Vec<u16> = wizard
            .candidate()
            .expect("a candidate")
            .ports
            .iter()
            .map(|port| port.host)
            .collect();
        let shift = 7000 - i32::from(hosts[0]);
        let expected: Vec<u16> = hosts
            .iter()
            .map(|host| u16::try_from(i32::from(*host) + shift).expect("a port"))
            .collect();
        assert_eq!(moved, expected);
        let text = bench.text(&wizard).join("\n");
        assert!(text.contains("the others move with it"), "{text}");
    }

    #[test]
    fn the_preview_marks_only_new_lines() {
        assert_eq!(
            preview_lines(Some("a\nb\nc\n"), "a\nx\nb\n"),
            [
                (false, "a".to_owned()),
                (true, "x".to_owned()),
                (false, "b".to_owned())
            ]
        );
        assert_eq!(
            preview_lines(None, "a\nb\n"),
            [(true, "a".to_owned()), (true, "b".to_owned())]
        );
    }

    #[tokio::test]
    async fn a_clash_or_refusal_stays_on_its_step() {
        let store = MemStore::demo();
        let db = stored(&store, "postgres", "db", 6000).await;
        let own = shift_ports(&db.ports, 6001).expect("a port");
        store
            .set_component_use(db.id, ids::PROJECT_AGY, ProjectUse::Own(own))
            .await
            .expect("own use");
        let bench = Bench::new().await;
        let mut wizard = postgres_named(&bench, &store, None).await;
        // A name the rules refuse.
        let _ = bench.key(&mut wizard, "A");
        let _ = bench.key(&mut wizard, "enter");
        assert_eq!(wizard.step(), Step::NamePort);
        let why = wizard.error.clone().expect("refused");
        assert!(why.contains("is not a component name"), "{why}");
        assert!(
            bench.text(&wizard).join(" ").contains(&why),
            "on its error line"
        );
        // A name already taken in the workspace.
        wizard.name = TextField::with_text("db");
        let _ = bench.key(&mut wizard, "enter");
        assert_eq!(wizard.step(), Step::NamePort);
        assert_eq!(wizard.error, Some(component_name_taken("db")));
        // A name whose compose service clashes with an existing own instance.
        wizard.name = TextField::with_text("db-agy");
        wizard.port = TextField::with_text("6002");
        let _ = bench.key(&mut wizard, "enter");
        assert_eq!(wizard.step(), Step::NamePort);
        assert_eq!(wizard.error, Some(component_service_clash("db-agy")));
        // A port that is not one.
        wizard.name = TextField::with_text("db2");
        wizard.port = TextField::with_text("70000");
        let _ = bench.key(&mut wizard, "enter");
        assert_eq!(wizard.error.as_deref(), Some(PORT_REFUSAL));
        assert_eq!(wizard.step(), Step::NamePort);
    }

    fn report() -> CatalogueUpdateReport {
        CatalogueUpdateReport {
            used: CatalogueSourceUsed::Published {
                url: "https://example.test/components.toml".to_owned(),
                revision: 2,
            },
            outcome: CatalogueMergeOutcome {
                added: vec!["a".to_owned()],
                ..CatalogueMergeOutcome::default()
            },
            tag_failures: Vec::new(),
        }
    }

    #[tokio::test]
    async fn u_sends_one_update_and_the_report_replaces_the_age() {
        let store = MemStore::demo();
        let bench = Bench::new().await;
        let mut wizard = opened(&store, None).await;
        let text = bench.text(&wizard);
        assert!(
            text[0].starts_with("catalogue updated today \u{b7} U update"),
            "{text:#?}"
        );
        assert!(matches!(
            bench.key(&mut wizard, "U"),
            WizardOutcome::Send(request)
                if matches!(*request, StoreRequest::UpdateComponentCatalogue)
        ));
        assert!(
            matches!(bench.key(&mut wizard, "U"), WizardOutcome::Stay),
            "a second `U` is ignored while the first runs"
        );
        assert_eq!(bench.text(&wizard)[0], UPDATING);
        let outcome = wizard.on_reply(&StoreReply::ComponentCatalogueUpdated(Box::new(report())));
        assert!(
            matches!(&outcome, WizardOutcome::Send(request)
                if matches!(**request, StoreRequest::ComponentKinds)),
            "the kinds are read again: {outcome:?}"
        );
        let _ = wizard.on_reply(&catalogue(&store).await);
        assert_eq!(bench.text(&wizard)[0], report_line(&report()));
        assert!(matches!(
            bench.key(&mut wizard, "U"),
            WizardOutcome::Send(request)
                if matches!(*request, StoreRequest::UpdateComponentCatalogue)
        ));
    }

    #[tokio::test]
    async fn a_narrow_pane_wraps_the_sentences_and_folds_the_crumbs() {
        let store = MemStore::demo();
        let bench = Bench::new().await;
        let ctx = bench.ctx();
        let at = |wizard: &ComponentWizard, width: u16| -> Vec<String> {
            let lines = wizard.lines(width, &ctx);
            assert!(
                lines.iter().all(|line| line.width() <= usize::from(width)),
                "{lines:#?}"
            );
            lines
                .iter()
                .map(|line| line.to_string().trim().to_owned())
                .collect()
        };
        // The empty type's note on a line of its own, whole, in the pane's 48 cells at 100 x 30.
        let mut wizard = opened(&store, None).await;
        let text = at(&wizard, 48);
        assert!(
            text.iter().any(|line| line == "custom image (0)"),
            "{text:#?}"
        );
        assert!(text.iter().any(|line| line == NO_KIND_YET), "{text:#?}");
        // floci's plan is the longest: every crumb shows, folded at a separator.
        to_kind(&bench, &mut wizard, &store, "floci").await;
        let text = at(&wizard, 48).join(" ");
        assert!(
            text.contains("clouds \u{203a} name & port \u{203a} preview"),
            "{text}"
        );
        // Offline: the whole sentence, wrapped.
        let (mut wizard, _) = ComponentWizard::new(platform(&store).await, None);
        let _ = wizard.on_reply(&StoreReply::Failed {
            request: READ_NAME,
            message: "the database is unreachable from this box right now".to_owned(),
        });
        let text = at(&wizard, 30).join(" ");
        assert!(
            text.contains("the database is unreachable from this box right now"),
            "{text}"
        );
        // A failed update: the whole sentence, wrapped.
        let mut wizard = opened(&store, None).await;
        let _ = bench.key(&mut wizard, "U");
        let _ = wizard.on_reply(&StoreReply::Failed {
            request: UPDATE_NAME,
            message: "the catalogue source answered 503 Service Unavailable".to_owned(),
        });
        let text = at(&wizard, 30).join(" ");
        assert!(
            text.contains("the catalogue source answered 503 Service Unavailable"),
            "{text}"
        );
    }

    /// Postgres through to the preview, then its `y`: the add it sends.
    async fn at_preview(
        bench: &Bench,
        store: &MemStore,
        project: Option<ProjectId>,
    ) -> (ComponentWizard, NewComponent) {
        let mut wizard = postgres_named(bench, store, project).await;
        let _ = bench.key(&mut wizard, "enter");
        assert_eq!(wizard.step(), Step::Preview, "{:?}", wizard.error);
        let outcome = bench.key(&mut wizard, "y");
        let WizardOutcome::Send(request) = outcome else {
            panic!("{outcome:?}");
        };
        let StoreRequest::AddComponent { new } = *request else {
            panic!("the add is sent");
        };
        (wizard, *new)
    }

    #[tokio::test]
    async fn a_failed_add_stays_on_the_preview_with_the_sentence() {
        let store = MemStore::demo();
        let bench = Bench::new().await;
        let (mut wizard, _) = at_preview(&bench, &store, None).await;
        let sentence = "port 5432 is in use on this box";
        let outcome = wizard.on_reply(&StoreReply::Failed {
            request: ADD_COMPONENT,
            message: sentence.to_owned(),
        });
        assert!(matches!(outcome, WizardOutcome::Stay));
        assert_eq!(wizard.step(), Step::Preview);
        assert!(bench.text(&wizard).iter().any(|line| line == sentence));
        assert!(
            matches!(bench.key(&mut wizard, "y"), WizardOutcome::Send(_)),
            "`y` sends again"
        );
    }

    #[tokio::test]
    async fn y_sends_the_add_and_stays_until_it_lands() {
        let store = MemStore::demo();
        let bench = Bench::new().await;
        let (mut wizard, new) = at_preview(&bench, &store, None).await;
        assert_eq!(new.name, "postgres");
        assert_eq!(new.version, "18");
        assert_eq!(new.project_id, None);
        assert_eq!(
            new.ports.iter().map(|port| port.host).collect::<Vec<_>>(),
            [5432]
        );
        assert_eq!(wizard.step(), Step::Preview, "the wizard stays");
        let text = bench.text(&wizard).join("\n");
        assert!(text.contains("+   postgres:"), "{text}");
        assert!(text.contains(ADDING), "{text}");
        assert!(matches!(bench.key(&mut wizard, "y"), WizardOutcome::Stay));

        // Another write lands: the wizard stays, over the new rows.
        let other = ComponentsChange {
            read: platform(&store).await,
            landed: Some(ComponentId::new()),
        };
        let outcome = wizard.on_reply(&StoreReply::ComponentsChanged(Box::new(other)));
        assert!(matches!(outcome, WizardOutcome::Stay));
        store.add_component(new.clone()).await.expect("added");
        let landed = ComponentsChange {
            read: platform(&store).await,
            landed: Some(new.id),
        };
        let outcome = wizard.on_reply(&StoreReply::ComponentsChanged(Box::new(landed)));
        assert!(matches!(outcome, WizardOutcome::Close), "{outcome:?}");
    }

    #[tokio::test]
    async fn without_a_folder_the_port_step_says_database_only() {
        let store = MemStore::demo();
        let bench = Bench::new().await;
        let mut wizard = opened(&store, None).await;
        to_kind(&bench, &mut wizard, &store, "postgres").await;
        let outcome = bench.key(&mut wizard, "enter");
        assert!(bench.text(&wizard).iter().any(|line| line == PROPOSING));
        let _ = wizard.on_reply(&proposed(&outcome, false));
        let text = bench.text(&wizard);
        assert!(text.iter().any(|line| line == DATABASE_ONLY), "{text:#?}");
        let mut probed = postgres_named(&bench, &store, None).await;
        assert!(!bench.text(&probed).iter().any(|line| line == DATABASE_ONLY));
        let _ = bench.key(&mut probed, "esc");
        assert_eq!(probed.step(), Step::Version);
    }

    #[tokio::test]
    async fn n_goes_back_and_esc_on_the_first_step_closes() {
        let store = MemStore::demo();
        let bench = Bench::new().await;
        let mut wizard = opened(&store, None).await;
        let _ = bench.key(&mut wizard, "enter");
        assert_eq!(wizard.step(), Step::Kind);
        assert!(matches!(bench.key(&mut wizard, "n"), WizardOutcome::Stay));
        assert_eq!(wizard.step(), Step::Type);
        assert!(matches!(
            bench.key(&mut wizard, "esc"),
            WizardOutcome::Close
        ));

        // An empty type refuses, with where kinds are added.
        let mut wizard = opened(&store, None).await;
        while wizard.component_type() != ComponentType::CustomImage {
            let _ = bench.key(&mut wizard, "j");
        }
        let _ = bench.key(&mut wizard, "enter");
        assert_eq!(wizard.step(), Step::Type);
        assert_eq!(wizard.error.as_deref(), Some(NO_KIND_YET));

        // Offline the catalogue is not read: the wizard says so and only closes.
        let (mut wizard, _) = ComponentWizard::new(platform(&store).await, None);
        let _ = wizard.on_reply(&StoreReply::Failed {
            request: READ_NAME,
            message: "the database is unreachable".to_owned(),
        });
        let text = bench.text(&wizard).join("\n");
        assert!(text.contains(NEEDS_THE_DATABASE), "{text}");
        assert!(matches!(bench.key(&mut wizard, "j"), WizardOutcome::Stay));
        assert!(matches!(bench.key(&mut wizard, "U"), WizardOutcome::Stay));
        assert!(matches!(
            bench.key(&mut wizard, "enter"),
            WizardOutcome::Close
        ));
    }

    #[tokio::test]
    async fn a_project_row_adds_a_project_only_component() {
        let store = MemStore::demo();
        let bench = Bench::new().await;
        let (wizard, new) = at_preview(&bench, &store, Some(ids::PROJECT_AGY)).await;
        assert_eq!(new.project_id, Some(ids::PROJECT_AGY));
        assert!(wizard.title().ends_with("only agy"), "{}", wizard.title());
    }

    #[tokio::test]
    async fn the_top_line_is_neutral_until_the_catalogue_reads() {
        let store = MemStore::demo();
        let bench = Bench::new().await;
        let ctx = bench.ctx();
        let (mut wizard, _) = ComponentWizard::new(platform(&store).await, None);
        // While Reading: neither "not applied yet" nor `U update`, and the stack offers no `U`.
        let reading = bench.text(&wizard);
        assert!(
            !reading[0].contains("not applied yet") && !reading[0].contains("update"),
            "{reading:#?}"
        );
        assert_eq!(
            ctx.keys()
                .label(wizard.stack(), Act::WorkspacesUpdateCatalogue),
            None
        );

        // When Unavailable: still neutral and no `U`.
        let _ = wizard.on_reply(&StoreReply::Failed {
            request: READ_NAME,
            message: "store unreachable".to_owned(),
        });
        let unavailable = bench.text(&wizard);
        assert!(
            !unavailable[0].contains("not applied yet") && !unavailable[0].contains("update"),
            "{unavailable:#?}"
        );
        assert_eq!(
            ctx.keys()
                .label(wizard.stack(), Act::WorkspacesUpdateCatalogue),
            None
        );

        // Once Read with `state: None`: shows both "catalogue not applied yet" and `U update`.
        let _ = wizard.on_reply(&StoreReply::ComponentKinds {
            kinds: store.component_kinds().await.expect("a memory read"),
            state: None,
        });
        let read = bench.text(&wizard);
        assert_eq!(
            read[0], "catalogue not applied yet \u{b7} U update",
            "{read:#?}"
        );
        assert_eq!(
            ctx.keys()
                .label(wizard.stack(), Act::WorkspacesUpdateCatalogue)
                .as_deref(),
            Some("U")
        );
    }

    #[tokio::test]
    async fn esc_and_n_stay_on_preview_while_add_is_sending() {
        let store = MemStore::demo();
        let bench = Bench::new().await;
        let (mut wizard, _) = at_preview(&bench, &store, None).await;
        assert!(matches!(bench.key(&mut wizard, "esc"), WizardOutcome::Stay));
        assert_eq!(wizard.step(), Step::Preview);
        assert!(matches!(bench.key(&mut wizard, "n"), WizardOutcome::Stay));
        assert_eq!(wizard.step(), Step::Preview);
        assert_eq!(
            bench.ctx().keys().hint(wizard.stack(), wizard.hint()),
            "J/K scroll"
        );

        let _ = wizard.on_reply(&StoreReply::Failed {
            request: ADD_COMPONENT,
            message: "port in use".to_owned(),
        });
        assert!(matches!(bench.key(&mut wizard, "esc"), WizardOutcome::Stay));
        assert_eq!(wizard.step(), Step::NamePort);
    }

    #[tokio::test]
    async fn switching_types_clears_the_previous_kinds_crumbs() {
        let store = MemStore::demo();
        let bench = Bench::new().await;
        let mut wizard = opened(&store, None).await;
        // Choose `floci`, which adds `Step::Clouds`.
        to_kind(&bench, &mut wizard, &store, "floci").await;
        assert!(wizard.wizard.steps().contains(&Step::Clouds));
        // Back to `Type` and pick `database`: `Clouds` leaves the crumbs before a database kind is chosen.
        let _ = bench.key(&mut wizard, "esc");
        let _ = bench.key(&mut wizard, "esc");
        assert_eq!(wizard.step(), Step::Type);
        for _ in 0..4 {
            let _ = bench.key(&mut wizard, "k");
        }
        assert_eq!(wizard.component_type(), ComponentType::Database);
        let _ = bench.key(&mut wizard, "enter");
        assert_eq!(wizard.step(), Step::Kind);
        assert!(
            !wizard.wizard.steps().contains(&Step::Clouds),
            "{:?}",
            wizard.wizard.steps()
        );
    }

    #[tokio::test]
    async fn a_failed_port_proposal_retries_when_reentering_name_port() {
        let store = MemStore::demo();
        let bench = Bench::new().await;
        let mut wizard = opened(&store, None).await;
        to_kind(&bench, &mut wizard, &store, "postgres").await;
        let first = bench.key(&mut wizard, "enter");
        assert!(matches!(
            first,
            WizardOutcome::Send(ref request) if matches!(**request, StoreRequest::ProposeComponentPorts { .. })
        ));
        let _ = wizard.on_reply(&StoreReply::Failed {
            request: PROPOSE_COMPONENT_PORTS,
            message: "store unreachable".to_owned(),
        });
        let _ = bench.key(&mut wizard, "esc");
        assert_eq!(wizard.step(), Step::Version);
        let retry = bench.key(&mut wizard, "enter");
        assert!(
            matches!(
                retry,
                WizardOutcome::Send(ref request) if matches!(**request, StoreRequest::ProposeComponentPorts { .. })
            ),
            "re-entering NamePort retries the failed proposal: {retry:?}"
        );
    }

    #[tokio::test]
    async fn list_steps_scroll_to_keep_the_selection_in_view() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let store = MemStore::demo();
        let bench = Bench::new().await;
        let mut wizard = opened(&store, None).await;
        let draw = |wizard: &ComponentWizard| -> String {
            let mut terminal = Terminal::new(TestBackend::new(60, 8)).expect("test terminal");
            let ctx = bench.ctx();
            terminal
                .draw(|frame| wizard.render(frame, frame.area(), Focus::Focused, &ctx))
                .expect("draw");
            let buf = terminal.backend().buffer();
            (0..8)
                .map(|y| {
                    (0..60)
                        .map(|x| buf[(x, y)].symbol())
                        .collect::<String>()
                        .trim_end()
                        .to_owned()
                })
                .collect::<Vec<_>>()
                .join("\n")
        };

        // 8 rows total: 2 border + 3 header = 3 body rows. Stepping down to the 6th type
        // (`search`) must scroll it into view; stepping back up to `database` brings it back.
        for _ in 0..5 {
            let _ = bench.key(&mut wizard, "j");
        }
        assert_eq!(wizard.component_type(), ComponentType::Search);
        let screen = draw(&wizard);
        assert!(screen.contains("search (1)"), "{screen}");

        for _ in 0..5 {
            let _ = bench.key(&mut wizard, "k");
        }
        assert_eq!(wizard.component_type(), ComponentType::Database);
        let screen = draw(&wizard);
        assert!(screen.contains("database (2)"), "{screen}");

        // On `Kind` (CloudEmulator has 4 kinds + 1 title row = 5 rows in a 3-row body).
        for _ in 0..3 {
            let _ = bench.key(&mut wizard, "j");
        }
        let _ = bench.key(&mut wizard, "enter");
        for _ in 0..3 {
            let _ = bench.key(&mut wizard, "j");
        }
        let screen = draw(&wizard);
        assert!(screen.contains("floci"), "{screen}");
        for _ in 0..3 {
            let _ = bench.key(&mut wizard, "k");
        }
        let screen = draw(&wizard);
        assert!(screen.contains("cloud emulator"), "{screen}");
    }
}
