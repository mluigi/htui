//! The `render` topic of `requirements`.

use super::*;

impl RequirementsView {
    // --- render ------------------------------------------------------------------------------

    /// The keys of the current mode through its stack: Browse's other view first (MOD-118 M2 D8),
    /// then the writes, dimmed where a write would be refused, then `go to`, `filter` and the
    /// motion; a form's or the filter's
    /// own. `None` when no key of it is bound.
    pub(crate) fn keys_line(&self, keys: &Keys, theme: &Theme) -> Option<Line<'static>> {
        let stack = self.key_stack();
        let line = match &self.mode {
            // MOD-118 M3: under the modal the panes are drawn as browsing, the modal's keys on
            // its own border.
            Mode::Browse => {
                let stack = views::WORKSPACES_REQUIREMENTS;
                let writes = if self.writes_allowed() {
                    theme.base
                } else {
                    theme.dim
                };
                let toggle = match self.view {
                    View::Tree => HINT_TO_GRAPH,
                    View::Graph => HINT_TO_TREE,
                };
                let mut spans = Vec::new();
                for (spec, style) in [
                    (toggle, theme.base),
                    (HINT_WRITES, writes),
                    (HINT_MOVE, theme.base),
                ] {
                    let text = keys.hint(stack, spec);
                    if text.is_empty() {
                        continue;
                    }
                    if !spans.is_empty() {
                        spans.push(Span::styled(" \u{b7} ", theme.base));
                    }
                    spans.push(Span::styled(text, style));
                }
                Line::from(spans)
            }
            Mode::Filter { .. } => Line::styled(keys.hint(stack, FILTER_HINT), theme.dim),
            Mode::NewArea(_) => Line::styled(keys.hint(stack, FORM_HINT), theme.dim),
            Mode::Requirement(form) => {
                let mut text = keys.hint(
                    stack,
                    if form.draft().is_some() {
                        DRAFT_FORM_HINT
                    } else {
                        FORM_HINT
                    },
                );
                if form.focus == FormFocus::Priority {
                    let priority = keys.hint(stack, PRIORITY_HINT);
                    if !priority.is_empty() {
                        text = if text.is_empty() {
                            priority
                        } else {
                            format!("{priority} \u{b7} {text}")
                        };
                    }
                }
                Line::styled(text, theme.dim)
            }
            Mode::Withdraw(form) => Line::styled(
                keys.hint(
                    stack,
                    if form.draft().is_some() {
                        DRAFT_WITHDRAW_HINT
                    } else {
                        WITHDRAW_HINT
                    },
                ),
                theme.dim,
            ),
        };
        (line.width() > 0).then_some(line)
    }

    /// The slug a `⇢` row names for `project`.
    pub(super) fn slug_of(&self, project: ProjectId) -> String {
        self.label(project)
    }

    /// The pane's content in `area` (the pane's inner rect; the tab draws the pane): the legend,
    /// the tree (or MOD-118 M2's graph, D10), and under it the selected requirement's detail or
    /// the open form (D7); the notice at the foot.
    pub(crate) fn render(&self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
        let theme = ctx.theme;
        let width = usize::from(area.width).max(1);
        let (notice_text, tone) = match &self.notice {
            Some(Notice::Info(text)) => (text.as_str(), Tone::Info),
            Some(Notice::Error(text)) => (text.as_str(), Tone::Error),
            None => ("", Tone::Info),
        };
        let mut notice = if notice_text.is_empty() {
            Vec::new()
        } else {
            wrapped(notice_text, width.saturating_sub(1).max(1))
        };
        notice.truncate(NOTICE_LINES);
        let notice_rows = u16::try_from(notice.len()).unwrap_or(0).min(area.height);
        let [content, notice_area] =
            Layout::vertical([Constraint::Min(0), Constraint::Length(notice_rows)]).areas(area);
        frame.render_widget(
            Paragraph::new(
                notice
                    .into_iter()
                    .map(|line| kit_text::notice(&format!(" {line}"), tone, theme))
                    .collect::<Vec<_>>(),
            ),
            notice_area,
        );
        let (Some(snapshot), Some(owner)) = (&self.snapshot, self.owner) else {
            match &self.unavailable {
                Some(error) => {
                    empty::render_failed(frame, content, error, NextStep(READ_AGAIN), theme)
                }
                None => empty::render(frame, content, NOT_READ, NextStep(NOT_READ_NEXT), theme),
            }
            return;
        };
        // The legend, and D4's sentence offline.
        let mut legend = vec![Line::styled(tree::LEGEND, theme.dim)];
        if !snapshot.writable {
            legend.extend(
                wrapped(tree::OFFLINE_COVERAGE, width)
                    .into_iter()
                    .map(|line| Line::styled(line, theme.dim)),
            );
        }
        let legend_rows = u16::try_from(legend.len()).unwrap_or(1).min(content.height);
        let [legend_area, body] =
            Layout::vertical([Constraint::Length(legend_rows), Constraint::Min(0)]).areas(content);
        frame.render_widget(Paragraph::new(legend), legend_area);
        let form = self.form_open();
        if form && area.height < SPLIT_ROWS {
            self.render_lower(frame, body, ctx);
            return;
        }
        let (tree_area, lower) = if area.height < SPLIT_ROWS {
            (body, Rect::default())
        } else {
            let [top, bottom] =
                Layout::vertical([Constraint::Fill(3), Constraint::Fill(2)]).areas(body);
            (top, bottom)
        };
        match self.view {
            View::Tree => self.render_tree(frame, tree_area, snapshot, owner, ctx),
            View::Graph => self.render_graph(frame, tree_area, snapshot, owner, ctx),
        }
        if !lower.is_empty() {
            self.render_lower(frame, lower, ctx);
        } else {
            self.pane_rows.set(0);
        }
    }

    /// The filter band at the top of `area` while one is typed or applied; the rest of `area`.
    /// `None` (with the empty state drawn) when the owner has no entry.
    pub(super) fn render_band(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        snapshot: &RequirementsSnapshot,
        owner: Owner,
        ctx: &Ctx<'_>,
    ) -> Option<Rect> {
        let theme = ctx.theme;
        if tree::entry(snapshot, owner).is_none() {
            empty::render(
                frame,
                area,
                NO_SCOPE_ROW,
                NextStep(NO_SCOPE_ROW_NEXT),
                theme,
            );
            return None;
        }
        let shown = tree::count(snapshot, owner, &self.filter);
        let total = tree::count(snapshot, owner, "");
        let band = match &self.mode {
            Mode::Filter { field } => Some(Filter::Typing {
                field,
                shown,
                total,
            }),
            _ if !self.filter.is_empty() => Some(Filter::Applied {
                query: &self.filter,
                shown,
                total,
            }),
            _ => None,
        };
        let band_rows = u16::from(band.is_some()).min(area.height);
        if let Some(band) = &band {
            filter::render(frame, area, band, ctx.accent(), theme);
        }
        Some(Rect {
            y: area.y + band_rows,
            height: area.height - band_rows,
            ..area
        })
    }

    /// No row at all: no area (the key that adds one), or none under the filter (its clearing
    /// key).
    pub(super) fn render_no_rows(&self, frame: &mut Frame<'_>, body: Rect, ctx: &Ctx<'_>) {
        let theme = ctx.theme;
        if self.filter.is_empty() {
            let next = ctx
                .keys()
                .label(views::WORKSPACES_REQUIREMENTS, Act::RequirementsNewArea)
                .map_or_else(
                    || NO_AREAS_UNBOUND.to_owned(),
                    |key| format!("`{key}` adds one"),
                );
            empty::render(frame, body, NO_AREAS, NextStep(&next), theme);
        } else {
            let key = match self.mode {
                Mode::Filter { .. } => ctx.keys().label(views::CAPTURE, Act::FieldCancel),
                _ => ctx.keys().label(views::WORKSPACES_REQUIREMENTS, Act::Back),
            };
            let next = key.map_or_else(
                || CLEAR_THE_FILTER.to_owned(),
                |key| format!("{key} clears the filter"),
            );
            empty::render(frame, body, NOTHING_MATCHES, NextStep(&next), theme);
        }
    }

    /// The tree in `area`: the filter band first while one is typed or applied, then the rows.
    pub(super) fn render_tree(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        snapshot: &RequirementsSnapshot,
        owner: Owner,
        ctx: &Ctx<'_>,
    ) {
        let theme = ctx.theme;
        let Some(body) = self.render_band(frame, area, snapshot, owner, ctx) else {
            return;
        };
        let slugs = |project: ProjectId| self.slug_of(project);
        let look = Look {
            owner,
            fold: &self.fold,
            filter: &self.filter,
            cursor: self.selected,
            slugs: &slugs,
            width: usize::from(body.width.saturating_sub(1)),
        };
        let (rows, cursor) = tree::lines(snapshot, &look, theme);
        if rows.is_empty() {
            self.render_no_rows(frame, body, ctx);
            return;
        }
        let offset = window(cursor.unwrap_or(0), rows.len(), usize::from(body.height));
        list::render(frame, body, &rows, cursor, offset, ctx.accent(), theme);
    }

    /// MOD-118 M2 D10: the graph in `area`, under the filter band as the tree is; a canvas of a
    /// new size keeps the cursor's card on screen (D4). An entry with rows but no node says the
    /// tree shows them.
    pub(super) fn render_graph(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        snapshot: &RequirementsSnapshot,
        owner: Owner,
        ctx: &Ctx<'_>,
    ) {
        let theme = ctx.theme;
        let Some(body) = self.render_band(frame, area, snapshot, owner, ctx) else {
            return;
        };
        let projection = self.projection();
        let label = |project: ProjectId| self.label(project);
        let cursor = projection.node_for(self.selected, snapshot);
        let mut canvas = self.graph.borrow_mut();
        canvas.sync(&projection, cursor, snapshot, &label, theme);
        if projection.nodes.is_empty() {
            if tree::rows(snapshot, owner, &Fold::default(), &self.filter).is_empty() {
                self.render_no_rows(frame, body, ctx);
            } else {
                let next = ctx
                    .keys()
                    .label(views::WORKSPACES_REQUIREMENTS, Act::RequirementsToggleView)
                    .map_or_else(
                        || NOTHING_TO_DRAW_UNBOUND.to_owned(),
                        |key| format!("`{key}` shows the tree"),
                    );
                empty::render(frame, body, NOTHING_TO_DRAW, NextStep(&next), theme);
            }
            return;
        }
        canvas.render(frame, body);
    }

    /// The lower part: a title rule, then the open form or the selected row's detail.
    pub(super) fn render_lower(&self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
        let theme = ctx.theme;
        let snapshot = self.snapshot.as_ref();
        let anchor = self.cursor_subject();
        let title = match &self.mode {
            Mode::NewArea(form) => format!("New area in {}", self.label(form.project)),
            Mode::Requirement(form) => match &form.target {
                FormTarget::Amend {
                    key,
                    expected_version,
                    ..
                } => format!("Amend {key} (v{expected_version})"),
                // MOD-118 M4 D14: `draft:9 · amend W-PLT-1 · agy:FIX-1`.
                FormTarget::AmendDraft { note, key, .. } => {
                    format!("{} \u{b7} amend {key} \u{b7} {}", note.draft, note.proposer)
                }
            },
            Mode::Withdraw(form) => match form.draft() {
                Some(note) => format!(
                    "{} \u{b7} withdraw {} \u{b7} {}",
                    note.draft,
                    form.key(),
                    note.proposer
                ),
                None => format!("Withdraw {}", form.key()),
            },
            Mode::Browse | Mode::Filter { .. } => match (self.selected, snapshot) {
                (Some(Row::Area(id)), Some(snapshot)) => tree::area(snapshot, id)
                    .map_or_else(String::new, |row| format!("{} {}", row.code, row.title)),
                (Some(Row::Draft(id)), Some(snapshot)) => snapshot
                    .drafts
                    .iter()
                    .find(|draft| draft.id == id)
                    .map_or_else(String::new, |draft| draft.reference().to_string()),
                (_, Some(snapshot)) => anchor
                    .and_then(|id| snapshot.requirement(id))
                    .map_or_else(String::new, |row| row.key.clone()),
                _ => String::new(),
            },
        };
        let rule_width = usize::from(area.width);
        let head = if title.is_empty() {
            "\u{2500}".repeat(rule_width)
        } else {
            let lead = format!("\u{2500} {title} ");
            let rest = rule_width.saturating_sub(crate::ui::cells::cell_width(&lead));
            format!("{lead}{}", "\u{2500}".repeat(rest))
        };
        let [rule, rest] =
            Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(area);
        frame.render_widget(
            Paragraph::new(Line::styled(
                crate::ui::cells::clip(&head, rule_width),
                theme.title,
            )),
            rule,
        );
        let accent = ctx.accent();
        match &self.mode {
            Mode::NewArea(form) => form.render(frame, rest, accent, theme),
            Mode::Requirement(form) => form.render(frame, rest, accent, theme),
            Mode::Withdraw(form) => {
                let body = snapshot
                    .and_then(|snapshot| snapshot.requirement(form.id()))
                    .map_or("", |row| row.body.as_str());
                form.render(frame, rest, body, accent, theme);
            }
            Mode::Browse | Mode::Filter { .. } => {
                let lines = self.detail_lines(rest.width, theme);
                self.pane_rows.set(lines.len());
                frame.render_widget(
                    Paragraph::new(lines).scroll((self.scroll.offset(), 0)),
                    rest,
                );
            }
        }
    }

    /// The selected row's detail, `width` cells wide: an area's header lines, or its
    /// [`subject`](Self::subject)'s body, rationale, facts and revisions (its coverage is the
    /// tree's, D7).
    pub(super) fn detail_lines(&self, width: u16, theme: &Theme) -> Vec<Line<'static>> {
        let (Some(snapshot), Some(selected)) = (&self.snapshot, self.selected) else {
            return Vec::new();
        };
        if let Row::Area(id) = selected {
            let Some(area) = tree::area(snapshot, id) else {
                return Vec::new();
            };
            return self
                .owner
                .and_then(|owner| tree::entry(snapshot, owner))
                .map(|entry| detail::area_lines(area, entry, width, theme))
                .unwrap_or_default();
        }
        if let Row::Draft(id) = selected {
            return snapshot
                .drafts
                .iter()
                .find(|draft| draft.id == id)
                .map(|draft| draft_lines(snapshot, draft, usize::from(width), theme))
                .unwrap_or_default();
        }
        let Some(id) = self.subject(selected) else {
            return Vec::new();
        };
        match (&self.detail, &self.detail_error) {
            (Some(detail), _) if detail.requirement.id == id => detail::lines(detail, width, theme),
            (_, Some(error)) => vec![Line::styled(error.clone(), theme.error)],
            _ => {
                let key = snapshot.requirement(id).map_or("", |row| row.key.as_str());
                vec![Line::styled(format!("reading {key}\u{2026}"), theme.dim)]
            }
        }
    }
}
