//! `document_read` (MOD-112 M2 D4-D6, ANA-36 §7.2): an item's or a project's documents, by kind
//! and version, as an outline of ATX headings with stable slug ids and a section read in pages.
//!
//! D4: the owner is an item key ([`super::resolve_key`]) or a slug of the reach, which names that
//! project's owner documents (R-ENT-12, MOD-147 D2); the same `owner`, `doc_kind` and `version`
//! `item_read`'s `document_links` print. D5: [`outline`] finds the headings and their spans, never
//! line offsets. D6: a short body comes inline with its outline; a section reads in pages of
//! [`SECTION_PAGE_BYTES`] behind a cursor that pins its version.

use std::collections::{BTreeMap, HashMap};

use serde::Serialize;
use serde_json::Value;

use super::{
    Author, DocumentKindView, ReadRefusal, TOKEN_BACK_OFF, is_token_byte, mid_token, token_run_end,
    token_run_start,
};
use crate::model::{DocumentId, ItemId, ProjectId, ReadReach, StepId};
use crate::prompt::render::one_line_title;
use crate::scrub::Scrubber;
use crate::store::WorkerStore;

/// The largest body `document_read` returns inline with its outline (D6).
pub const DOCUMENT_INLINE_BYTES: usize = 8 * 1024;
/// The bytes of a section one `document_read` page holds at most (D6).
pub const SECTION_PAGE_BYTES: usize = 16 * 1024;
/// The outline entries one `document_read` answer holds at most (D5).
pub const OUTLINE_MAX: usize = 150;

/// One section of a document's [`outline`]: a heading and everything up to the next heading of
/// the same or a higher level, or the text before the first heading (`_top`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    /// The heading's slug, unique in the document; `_top` for the text before the first heading.
    pub id: String,
    /// The heading's `#` count; 0 for `_top`.
    pub level: u8,
    /// The heading's text; the document's title for `_top`.
    pub title: String,
    /// The byte offset of the heading's line.
    pub start: usize,
    /// The byte offset where the section ends.
    pub end: usize,
}

/// `document_read`'s arguments (D4).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DocumentQuery {
    /// An item key, or a slug of the reach; `None` is the session's item.
    pub owner: Option<String>,
    /// `document.kind`; `None` lists the owner's kinds.
    pub kind: Option<String>,
    /// The version to read; `None` is the latest.
    pub version: Option<i32>,
    /// The section id to read a page of; `None` is the outline.
    pub section: Option<String>,
    /// The `next_cursor` of a page: it carries the section and the version.
    pub cursor: Option<String>,
    /// An outline's `outline_next`: the outline continues after this section id.
    pub outline_from: Option<String>,
}

/// What `document_read` answers.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum DocumentRead {
    /// No kind named: the owner's kinds.
    Kinds(DocumentKinds),
    /// A kind named without a section: a version's outline.
    Outline(DocumentOutline),
    /// A section named, or a cursor: a page of that section.
    Page(SectionPage),
}

/// The owner's documents, one entry per kind (kinds by bytes).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DocumentKinds {
    /// The owner: an item's canonical key, or a project slug.
    pub owner: String,
    /// One entry per kind, for its latest version.
    pub documents: Vec<DocumentKindView>,
    /// Whether `documents` was cut to the read budget.
    #[serde(skip_serializing_if = "core::ops::Not::not")]
    pub kinds_truncated: bool,
}

/// One version of a document as its outline, and its body when short (D6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DocumentOutline {
    /// The owner: an item's canonical key, or a project slug.
    pub owner: String,
    /// `document.kind`.
    pub kind: String,
    /// The version read.
    pub version: i32,
    /// The latest version of the kind.
    pub latest: i32,
    /// `document.title` on one line, cut at 256 bytes.
    pub title: String,
    /// Who wrote the version.
    pub author: Author,
    /// The body's length in bytes.
    pub bytes: usize,
    /// The body's sections, at most [`OUTLINE_MAX`].
    pub outline: Vec<OutlineEntry>,
    /// Whether `outline` was cut.
    #[serde(skip_serializing_if = "core::ops::Not::not")]
    pub outline_truncated: bool,
    /// When `outline` was cut, its last entry's id: passed back as `outline_from` (with the
    /// same `version`), the outline goes on after it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outline_next: Option<String>,
    /// The whole body, when at most [`DOCUMENT_INLINE_BYTES`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
}

/// One section of a [`DocumentOutline`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OutlineEntry {
    /// The section id a `section` argument names.
    pub id: String,
    /// The heading's level; 0 for `_top`.
    pub level: u8,
    /// The heading's text on one line.
    pub title: String,
    /// The section's length in bytes, its subsections included.
    pub bytes: usize,
}

/// One page of a section (D6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SectionPage {
    /// The owner: an item's canonical key, or a project slug.
    pub owner: String,
    /// `document.kind`.
    pub kind: String,
    /// The version read: the cursor's, when one was passed.
    pub version: i32,
    /// The section id.
    pub section: String,
    /// The section's heading on one line.
    pub title: String,
    /// The page: at most [`SECTION_PAGE_BYTES`] of the section.
    pub text: String,
    /// The cursor of the next page, when the section goes on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    /// The text around each edge where the page meets a neighbouring page, for
    /// [`SectionPage::withhold_split_secrets`]; never serialised.
    #[serde(skip)]
    edges: Vec<Edge>,
}

/// The text around one edge of a [`SectionPage`]: up to [`TOKEN_BACK_OFF`] bytes on each side,
/// and the whole token run the edge falls inside, however long (MOD-112 M3 R1).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Edge {
    /// The section's text around the edge.
    context: String,
    /// The edge's offset in `context`.
    at: usize,
}

/// The rule a page is withheld by when a known secret runs across one of its edges: the
/// scrubber masks it whole, and neither page alone holds all of it.
const SPLIT_SECRET_RULE: &str = "known_secret";

impl Edge {
    /// The edge of `span` at `at` (a char boundary inside it). An edge inside a token run widens
    /// to the whole run, bounded by the section (MOD-112 M3 R1): a JWT longer than the fixed
    /// context is then seen whole by the scrub.
    fn around(span: &str, at: usize) -> Self {
        let start =
            floor_boundary(span, at.saturating_sub(TOKEN_BACK_OFF)).min(token_run_start(span, at));
        let mut end = (at + TOKEN_BACK_OFF).min(span.len());
        while !span.is_char_boundary(end) {
            end += 1;
        }
        let end = end.max(token_run_end(span, at));
        Self {
            context: span[start..end].to_owned(),
            at: at - start,
        }
    }

    /// The rule of a secret that runs across the edge, which neither side alone would show
    /// (R1 M-1): the scrubber refuses or masks the context differently from its two sides. When
    /// a side alone is refused too, the edge counts only inside a token run, where a credential
    /// could cross it. A side refused while the whole scrubs clean counts always: a known secret
    /// masked across the edge hides a credential's prefix on one side and its tail on the other.
    fn split_secret(&self, scrubber: &dyn Scrubber) -> Option<&'static str> {
        let scrub = |text: &str| {
            let mut value = Value::String(text.to_owned());
            scrubber
                .scrub(&mut value)
                .map_err(|unmasked| unmasked.rule)?;
            Ok::<_, &'static str>(match value {
                Value::String(text) => text,
                other => other.to_string(),
            })
        };
        let whole = scrub(&self.context);
        let before = scrub(&self.context[..self.at]);
        let after = scrub(&self.context[self.at..]);
        match (whole, before, after) {
            (Ok(whole), Ok(before), Ok(after)) => {
                (whole != before + &after).then_some(SPLIT_SECRET_RULE)
            }
            (Err(rule), Ok(_), Ok(_)) => Some(rule),
            (Err(rule), _, _) => mid_token(&self.context, self.at).then_some(rule),
            // The whole scrubs clean only because a known secret that crosses the edge masks the
            // credential a side alone is refused for: the other side holds the secret's rest.
            (Ok(_), Err(rule), _) | (Ok(_), _, Err(rule)) => Some(rule),
        }
    }
}

impl SectionPage {
    /// Withholds `text` when a credential or a known secret runs across an edge with the page
    /// before or after it (MOD-112 M2 R1 M-1): each page alone is clean, yet the two would show
    /// it. The tool calls this with the session's scrubber before it scrubs the answer.
    pub fn withhold_split_secrets(&mut self, scrubber: &dyn Scrubber) {
        if let Some(rule) = self
            .edges
            .iter()
            .find_map(|edge| edge.split_secret(scrubber))
        {
            self.text = super::withheld(rule);
        }
    }
}

/// The id of the section before a document's first heading. Always reserved, so a heading's id
/// does not move when a preamble appears or goes.
const TOP: &str = "_top";
/// The bytes a section id is cut at before a repeat's suffix.
const ID_BYTES: usize = 64;
/// The bytes of a heading's title an answer carries.
const TITLE_BYTES: usize = 256;
/// What a page's `text` may serialise to: half of [`super::READ_BUDGET`], so text that escapes
/// at more than a byte a byte still leaves room for the page's other fields.
const PAGE_JSON_BYTES: usize = super::READ_BUDGET / 2;
/// What an inline `body` may serialise to: a short body that escapes past this is read by
/// section instead.
const INLINE_JSON_BYTES: usize = 2 * DOCUMENT_INLINE_BYTES;
/// What an outline answer's fields beside `outline` are allowed for (`outline_truncated` and
/// slack), so the whole answer stays under [`super::READ_BUDGET`].
const OUTLINE_SLACK: usize = 1024;

/// The sections of `body` (D5), in document order, `_top` titled `title`.
///
/// A heading is an ATX heading (at most 3 leading spaces, 1 to 6 `#`, then a space, a tab or the
/// line end) outside a fenced code block (CommonMark's: a backtick fence's info string holds no
/// backtick, and a fence closes on a run at least as long followed by blanks only); setext
/// headings are not recognised. A section runs from its
/// heading's line to the next heading of the same or a higher level, or the end. The text before
/// the first heading is `_top` when it is not blank.
#[must_use]
pub fn outline(body: &str, title: &str) -> Vec<Section> {
    let headings = headings(body);
    let mut sections = Vec::with_capacity(headings.len() + 1);
    let first = headings.first().map_or(body.len(), |heading| heading.start);
    if !body[..first].trim().is_empty() {
        sections.push(Section {
            id: TOP.to_owned(),
            level: 0,
            title: title.to_owned(),
            start: 0,
            end: first,
        });
    }
    let mut seen = HashMap::from([(TOP.to_owned(), 0_usize)]);
    // The sections still open, by index into `sections`: each closes at the next heading of the
    // same or a higher level.
    let mut open: Vec<usize> = Vec::new();
    for heading in headings {
        while let Some(&index) = open.last() {
            if sections[index].level < heading.level {
                break;
            }
            sections[index].end = heading.start;
            open.pop();
        }
        open.push(sections.len());
        sections.push(Section {
            id: unique(&mut seen, slug(&heading.title)),
            level: heading.level,
            title: heading.title,
            start: heading.start,
            end: body.len(),
        });
    }
    sections
}

/// One ATX heading [`headings`] found.
struct Heading {
    start: usize,
    level: u8,
    title: String,
}

/// The ATX headings of `body` outside fenced code, in order.
fn headings(body: &str) -> Vec<Heading> {
    let mut found = Vec::new();
    // The open fence's character and run length.
    let mut fence: Option<(u8, usize)> = None;
    let mut start = 0;
    for raw in body.split_inclusive('\n') {
        let at = start;
        start += raw.len();
        let line = raw.strip_suffix('\n').unwrap_or(raw);
        let line = line.strip_suffix('\r').unwrap_or(line);
        let lead = run(line, b' ');
        if lead > 3 {
            continue;
        }
        let rest = &line[lead..];
        // CommonMark: a fence closes on a run of its character at least as long, then blanks.
        if let Some((mark, length)) = fence {
            let closing = run(rest, mark);
            if closing >= length && rest[closing..].trim_matches([' ', '\t']).is_empty() {
                fence = None;
            }
            continue;
        }
        // A backtick fence's info string holds no backtick; a line that breaks it is no fence.
        if let Some(mark) = b"`~".iter().copied().find(|mark| run(rest, *mark) >= 3) {
            let length = run(rest, mark);
            if mark == b'~' || !rest[length..].contains('`') {
                fence = Some((mark, length));
            }
            continue;
        }
        let hashes = run(rest, b'#');
        let level = u8::try_from(hashes).unwrap_or(u8::MAX);
        if (1..=6).contains(&level)
            && matches!(rest.as_bytes().get(hashes), None | Some(b' ' | b'\t'))
        {
            found.push(Heading {
                start: at,
                level,
                title: heading_title(&rest[hashes..]),
            });
        }
    }
    found
}

/// How many `byte`s `text` opens with.
fn run(text: &str, byte: u8) -> usize {
    text.bytes().take_while(|b| *b == byte).count()
}

/// A heading's text after its `#` run: trimmed, a closing `#` run (after a space, or alone)
/// dropped.
fn heading_title(text: &str) -> String {
    let text = text.trim();
    let open = text.trim_end_matches('#');
    if open.is_empty() || open.ends_with([' ', '\t']) {
        open.trim_end().to_owned()
    } else {
        text.to_owned()
    }
}

/// A heading's id (D5), GitHub's anchor rule: lowercased, alphanumerics, `-` and `_` kept, the
/// rest of the punctuation dropped, then each whitespace character one `-`, never collapsed
/// (`Tasks & Risks` is `tasks--risks`); cut at [`ID_BYTES`]; `section` when nothing is left.
fn slug(title: &str) -> String {
    let mut id: String = title
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_') || c.is_whitespace())
        .map(|c| if c.is_whitespace() { '-' } else { c })
        .collect();
    id.truncate(floor_boundary(&id, ID_BYTES));
    if id.is_empty() {
        "section".to_owned()
    } else {
        id
    }
}

/// `id`, or `id-1`, `id-2`, … when taken (GitHub's anchor rule); records the answer.
fn unique(seen: &mut HashMap<String, usize>, id: String) -> String {
    let mut candidate = id.clone();
    while seen.contains_key(&candidate) {
        let count = seen.entry(id.clone()).or_insert(0);
        *count += 1;
        candidate = format!("{id}-{count}");
    }
    seen.insert(candidate.clone(), 0);
    candidate
}

/// The largest char boundary of `text` at or below `max` (`super::cut`'s walk).
fn floor_boundary(text: &str, max: usize) -> usize {
    let mut end = max.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    end
}

/// `title` on one line, cut at [`TITLE_BYTES`].
fn short_title(title: &str) -> String {
    let mut title = one_line_title(title);
    title.truncate(floor_boundary(&title, TITLE_BYTES));
    title
}

/// The bytes `value` serialises to.
fn json_len(value: &impl Serialize) -> usize {
    serde_json::to_string(value).map_or(usize::MAX, |json| json.len())
}

/// The owner a read resolved (D4).
struct Owner {
    /// An item's canonical key, or the project's slug.
    name: String,
    of: OwnerOf,
}

/// Whose documents an [`Owner`] names.
#[derive(Clone, Copy)]
enum OwnerOf {
    /// An item's documents.
    Item(ItemId),
    /// A project's or a scope row's owner documents.
    Project(ProjectId),
}

/// One version of one of the owner's documents.
struct Version {
    kind: String,
    version: i32,
    title: String,
    step: Option<StepId>,
    body: Body,
}

/// Where a [`Version`]'s body is.
enum Body {
    /// An item document's: read on demand.
    Stored(DocumentId),
    /// An owner document's: read with the row.
    Inline(String),
}

/// A parsed `s:<version>:<offset>:<section>` cursor.
struct Cursor {
    version: i32,
    offset: usize,
    section: String,
}

/// The refusal of an owner that is neither an item nor a project of the reach (D4).
fn owner_out_of_scope(owner: &str) -> ReadRefusal {
    ReadRefusal::OutOfScope(format!(
        "{owner} is not an item or project of this workspace"
    ))
}

/// An [`ReadRefusal::Invalid`] reading `text`.
fn invalid(text: impl Into<String>) -> ReadRefusal {
    ReadRefusal::Invalid(text.into())
}

/// `cursor` as a [`Cursor`], `None` for anything this read does not hand out.
fn parse_cursor(cursor: &str) -> Option<Cursor> {
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let rest = cursor.strip_prefix("s:")?;
    let (version, rest) = rest.split_once(':')?;
    let (offset, section) = rest.split_once(':')?;
    if !digits(version) || !digits(offset) || section.is_empty() {
        return None;
    }
    Some(Cursor {
        version: version.parse().ok()?,
        offset: offset.parse().ok()?,
        section: section.to_owned(),
    })
}

/// The owner `owner` names, or the session's item when `None` (D4).
async fn resolve_owner<S: WorkerStore>(
    store: &S,
    reach: &ReadReach,
    session_item: Option<ItemId>,
    owner: Option<&str>,
) -> Result<Owner, ReadRefusal> {
    let item = match owner {
        None => {
            let Some(id) = session_item else {
                return Err(invalid("name an owner"));
            };
            match store.item(id).await? {
                Some(item) if reach.contains(item.project_id) => item,
                _ => return Err(owner_out_of_scope(&id.to_string())),
            }
        }
        Some(owner) => {
            if let Some(project) = reach.projects.iter().find(|known| known.slug == owner) {
                return Ok(Owner {
                    name: project.slug.clone(),
                    of: OwnerOf::Project(project.id),
                });
            }
            match super::resolve_key(store, reach, owner).await {
                Ok(item) => item,
                Err(ReadRefusal::OutOfScope(_)) => return Err(owner_out_of_scope(owner)),
                Err(other) => return Err(other),
            }
        }
    };
    let slug = reach.slug(item.project_id).unwrap_or_default();
    Ok(Owner {
        name: reach.canonical_key(item.project_id, slug, &item.key),
        of: OwnerOf::Item(item.id),
    })
}

/// Every version of every kind the owner has.
async fn versions<S: WorkerStore>(store: &S, owner: OwnerOf) -> Result<Vec<Version>, ReadRefusal> {
    Ok(match owner {
        OwnerOf::Item(item) => store
            .documents(item)
            .await?
            .into_iter()
            .map(|head| Version {
                kind: head.kind,
                version: head.version,
                title: head.title,
                step: head.produced_by_step_id,
                body: Body::Stored(head.id),
            })
            .collect(),
        OwnerOf::Project(project) => store
            .owner_documents(project)
            .await?
            .into_iter()
            .map(|row| Version {
                kind: row.kind,
                version: row.version,
                title: row.title,
                step: row.produced_by_step_id,
                body: Body::Inline(row.body),
            })
            .collect(),
    })
}

/// The authors of `steps` (M1 D8): an item's against its runs' steps; an owner document's step
/// is never one of a run the read can see.
async fn authors<S: WorkerStore>(
    store: &S,
    owner: OwnerOf,
    steps: &[Option<StepId>],
) -> Result<Vec<Author>, ReadRefusal> {
    let runs = match owner {
        OwnerOf::Item(item) if steps.iter().any(Option::is_some) => store.runs(item).await?,
        _ => Vec::new(),
    };
    let known = super::steps_of(&runs);
    Ok(steps
        .iter()
        .map(|step| super::author(*step, &known))
        .collect())
}

/// The owner's kinds (kinds by bytes), each for its latest version.
async fn kinds<S: WorkerStore>(
    store: &S,
    owner: OwnerOf,
    versions: &[Version],
) -> Result<Vec<DocumentKindView>, ReadRefusal> {
    let mut kinds: BTreeMap<&str, Vec<&Version>> = BTreeMap::new();
    for version in versions {
        kinds.entry(&version.kind).or_default().push(version);
    }
    let latest: Vec<(usize, &Version)> = kinds
        .values()
        .filter_map(|rows| {
            let latest = rows.iter().max_by_key(|row| row.version)?;
            Some((rows.len(), *latest))
        })
        .collect();
    let steps: Vec<Option<StepId>> = latest.iter().map(|(_, row)| row.step).collect();
    let authors = authors(store, owner, &steps).await?;
    Ok(latest
        .into_iter()
        .zip(authors)
        .map(|((count, row), author)| DocumentKindView {
            kind: row.kind.clone(),
            latest_version: row.version,
            title: short_title(&row.title),
            versions: count,
            author,
        })
        .collect())
}

/// The page of `span` from `offset` (D6): at most [`SECTION_PAGE_BYTES`], cut at the window's
/// last `\n` when that lies past half the window, else after its last byte no credential holds
/// (R1 M-1), else on a char boundary; a window that serialises past [`PAGE_JSON_BYTES`] halves
/// until it does not.
fn page(span: &str, offset: usize) -> &str {
    let rest = &span[offset..];
    let mut window = SECTION_PAGE_BYTES;
    loop {
        let text = window_of(rest, window);
        if window <= 64 || json_len(&text) <= PAGE_JSON_BYTES {
            return text;
        }
        window /= 2;
    }
}

/// Whether paging `span` from its start reaches `offset` exactly: a page boundary this read
/// hands out as a cursor (MOD-112 M3 R1).
fn hands_out(span: &str, offset: usize) -> bool {
    let mut at = 0;
    while at < offset {
        let text = page(span, at);
        if text.is_empty() {
            return false;
        }
        at += text.len();
    }
    at == offset
}

/// `rest` cut to `window` bytes per D6.
fn window_of(rest: &str, window: usize) -> &str {
    if rest.len() <= window {
        return rest;
    }
    let end = floor_boundary(rest, window);
    let cut = &rest[..end];
    match cut.rfind('\n') {
        Some(newline) if newline > window / 2 => &rest[..=newline],
        _ if !mid_token(rest, end) => cut,
        // Every byte after the last non-token one is ASCII: the cut is a char boundary. A
        // window of token bytes only is cut where it is: the tool checks that edge.
        _ => match cut.bytes().rposition(|byte| !is_token_byte(byte)) {
            Some(stop) => &rest[..=stop],
            None => cut,
        },
    }
}

/// Reads a document of the reach (D4-D6): the owner's kinds, a version's outline, or a page of
/// one of its sections.
///
/// # Errors
/// [`ReadRefusal::OutOfScope`] for an owner that is neither an item nor a project of the reach;
/// [`ReadRefusal::Invalid`] for no owner without a session item, a kind, version or section the
/// owner does not have, or a cursor this read did not hand out (an offset inside a token run that
/// no paging from the section's start reaches included); [`ReadRefusal::Store`] when a read fails.
pub async fn document_read<S: WorkerStore>(
    store: &S,
    reach: &ReadReach,
    session_item: Option<ItemId>,
    query: &DocumentQuery,
) -> Result<DocumentRead, ReadRefusal> {
    if query.cursor.is_some() && (query.section.is_some() || query.version.is_some()) {
        return Err(invalid("a cursor carries its section and version"));
    }
    if query.outline_from.is_some() && (query.section.is_some() || query.cursor.is_some()) {
        return Err(invalid(
            "outline_from goes on with an outline, not a section",
        ));
    }
    let owner = resolve_owner(store, reach, session_item, query.owner.as_deref()).await?;
    let versions = versions(store, owner.of).await?;
    let Some(kind) = query.kind.as_deref() else {
        if query.version.is_some()
            || query.section.is_some()
            || query.cursor.is_some()
            || query.outline_from.is_some()
        {
            return Err(invalid("name a kind"));
        }
        let mut answer = DocumentKinds {
            documents: kinds(store, owner.of, &versions).await?,
            owner: owner.name,
            kinds_truncated: false,
        };
        super::fit(&mut answer, |answer, over| {
            let shed = super::shed_tail(&mut answer.documents, 0, over);
            answer.kinds_truncated |= shed;
            shed
        });
        return Ok(DocumentRead::Kinds(answer));
    };
    let of_kind: Vec<&Version> = versions.iter().filter(|row| row.kind == kind).collect();
    let Some(latest) = of_kind.iter().map(|row| row.version).max() else {
        let mut names: Vec<&str> = versions.iter().map(|row| row.kind.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        let has = if names.is_empty() {
            "it has none".to_owned()
        } else {
            format!("its kinds: {}", names.join(", "))
        };
        return Err(invalid(format!(
            "{} has no {kind} document; {has}",
            owner.name
        )));
    };
    let cursor = match query.cursor.as_deref() {
        None => None,
        Some(cursor) => Some(parse_cursor(cursor).ok_or_else(super::unknown_cursor)?),
    };
    let wanted = cursor
        .as_ref()
        .map_or(query.version, |cursor| Some(cursor.version))
        .unwrap_or(latest);
    let no_version = || {
        if cursor.is_some() {
            super::unknown_cursor()
        } else {
            invalid(format!(
                "{}'s {kind} has versions 1 to {latest}",
                owner.name
            ))
        }
    };
    let row = of_kind
        .into_iter()
        .find(|row| row.version == wanted)
        .ok_or_else(no_version)?;
    let body = match &row.body {
        Body::Inline(body) => body.clone(),
        Body::Stored(id) => store.document(*id).await?.ok_or_else(no_version)?.body,
    };
    let sections = outline(&body, &row.title);
    let Some(wanted) = cursor
        .as_ref()
        .map(|cursor| cursor.section.as_str())
        .or(query.section.as_deref())
    else {
        let from = match query.outline_from.as_deref() {
            None => 0,
            Some(from) => {
                sections
                    .iter()
                    .position(|section| section.id == from)
                    .ok_or_else(|| {
                        invalid(format!(
                            "{}'s {kind} v{} has no section {from}",
                            owner.name, row.version
                        ))
                    })?
                    + 1
            }
        };
        let author = authors(store, owner.of, &[row.step])
            .await?
            .pop()
            .unwrap_or(Author::Person);
        return Ok(DocumentRead::Outline(outline_answer(
            owner.name,
            kind,
            row,
            latest,
            author,
            body,
            &sections[from..],
        )));
    };
    let Some(section) = sections.iter().find(|section| section.id == wanted) else {
        return Err(match cursor {
            Some(_) => super::unknown_cursor(),
            None => invalid(format!(
                "{}'s {kind} v{} has no section {wanted}",
                owner.name, row.version
            )),
        });
    };
    let span = &body[section.start..section.end];
    let offset = cursor.as_ref().map_or(0, |cursor| cursor.offset);
    // MOD-112 M3 R1: an offset inside a token run is a cursor only when this read hands it out
    // (a run longer than a page), so no hand-written cursor starts a page on a credential's tail.
    if !span.is_char_boundary(offset) || (mid_token(span, offset) && !hands_out(span, offset)) {
        return Err(super::unknown_cursor());
    }
    let text = page(span, offset);
    let next = offset + text.len();
    let edges = [offset, next]
        .into_iter()
        .filter(|at| (1..span.len()).contains(at))
        .map(|at| Edge::around(span, at))
        .collect();
    Ok(DocumentRead::Page(SectionPage {
        owner: owner.name,
        kind: kind.to_owned(),
        version: row.version,
        section: section.id.clone(),
        title: short_title(&section.title),
        text: text.to_owned(),
        next_cursor: (next < span.len())
            .then(|| format!("s:{}:{next}:{}", row.version, section.id)),
        edges,
    }))
}

/// A version's outline answer (D6) from `sections` on: at most [`OUTLINE_MAX`] entries, fewer
/// when the answer would pass [`super::READ_BUDGET`], the last one's id as `outline_next` when
/// cut; the body inline when at most [`DOCUMENT_INLINE_BYTES`] (and it does not escape past
/// [`INLINE_JSON_BYTES`]).
fn outline_answer(
    owner: String,
    kind: &str,
    row: &Version,
    latest: i32,
    author: Author,
    body: String,
    sections: &[Section],
) -> DocumentOutline {
    let bytes = body.len();
    let inline = bytes <= DOCUMENT_INLINE_BYTES && json_len(&body) <= INLINE_JSON_BYTES;
    let mut answer = DocumentOutline {
        owner,
        kind: kind.to_owned(),
        version: row.version,
        latest,
        title: short_title(&row.title),
        author,
        bytes,
        outline: Vec::new(),
        outline_truncated: false,
        outline_next: None,
        body: inline.then_some(body),
    };
    let mut room = super::READ_BUDGET.saturating_sub(json_len(&answer) + OUTLINE_SLACK);
    for section in sections {
        let entry = OutlineEntry {
            id: section.id.clone(),
            level: section.level,
            title: short_title(&section.title),
            bytes: section.end - section.start,
        };
        // The entry and the comma before it.
        let cost = json_len(&entry) + 1;
        if answer.outline.len() == OUTLINE_MAX || cost > room {
            answer.outline_truncated = true;
            answer.outline_next = answer.outline.last().map(|entry| entry.id.clone());
            break;
        }
        room -= cost;
        answer.outline.push(entry);
    }
    answer
}

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use super::*;
    use crate::fixtures::{demo_at, ids};
    use crate::model::{NewDocument, NewOwnerDocument, ProjectId, WorkspaceId};
    use crate::reads::READ_BUDGET;
    use crate::scrub::MinimalScrubber;
    use crate::store::{MemStore, WriteStore};

    async fn reach(store: &MemStore, home: ProjectId, ws: Option<WorkspaceId>) -> ReadReach {
        WorkerStore::read_reach(store, home, ws)
            .await
            .expect("a fixture project")
    }

    async fn platform(store: &MemStore) -> ReadReach {
        reach(store, ids::PROJECT_HTUI, Some(ids::WORKSPACE_PLATFORM)).await
    }

    fn query(owner: &str, kind: Option<&str>) -> DocumentQuery {
        DocumentQuery {
            owner: Some(owner.to_owned()),
            kind: kind.map(str::to_owned),
            ..DocumentQuery::default()
        }
    }

    async fn read(store: &MemStore, query: &DocumentQuery) -> DocumentRead {
        let reach = platform(store).await;
        document_read(store, &reach, None, query)
            .await
            .unwrap_or_else(|refusal| panic!("{query:?}: {refusal}"))
    }

    async fn refused(store: &MemStore, query: &DocumentQuery) -> String {
        let reach = platform(store).await;
        match document_read(store, &reach, None, query).await {
            Err(refusal) => refusal.to_string(),
            Ok(answer) => panic!("{query:?}: expected a refusal, got {answer:?}"),
        }
    }

    fn outline_of(read: DocumentRead) -> DocumentOutline {
        match read {
            DocumentRead::Outline(outline) => outline,
            other => panic!("expected an outline, got {other:?}"),
        }
    }

    fn page_of(read: DocumentRead) -> SectionPage {
        match read {
            DocumentRead::Page(page) => page,
            other => panic!("expected a page, got {other:?}"),
        }
    }

    async fn write_item_document(store: &MemStore, item: ItemId, kind: &str, body: String) {
        WriteStore::write_document(
            store,
            NewDocument {
                id: DocumentId::new(),
                item_id: item,
                kind: kind.to_owned(),
                title: format!("A {kind}"),
                body,
                produced_by_step_id: None,
                created_by: ids::USER,
                created_at: demo_at(6, 0),
            },
        )
        .await
        .expect("an item document");
    }

    async fn write_goals(store: &MemStore, project: ProjectId, title: &str) {
        WriteStore::write_owner_document(
            store,
            NewOwnerDocument {
                id: DocumentId::new(),
                project_id: project,
                kind: "goals".to_owned(),
                title: title.to_owned(),
                body: format!("# {title}\n\nShip it.\n"),
                created_by: ids::USER,
                created_at: demo_at(6, 0),
            },
        )
        .await
        .expect("an owner document");
    }

    fn heads(sections: &[Section]) -> Vec<(&str, u8, &str)> {
        sections
            .iter()
            .map(|section| (section.id.as_str(), section.level, section.title.as_str()))
            .collect()
    }

    fn json_len(value: &impl Serialize) -> usize {
        serde_json::to_string(value).expect("serialises").len()
    }

    #[test]
    fn outline_finds_atx_headings_outside_fences() {
        let body = "# One\n\
                    ## Two ##\n\
                    \x20\x20\x20### Three\n\
                    ####### seven\n\
                    #nospace\n\
                    \x20\x20\x20\x20# four spaces is code\n\
                    ```\n\
                    # fenced\n\
                    ```\n\
                    ~~~~\n\
                    # tilde fenced\n\
                    ~~~\n\
                    # still fenced\n\
                    ~~~~\n\
                    Setext\n\
                    ======\n\
                    #### Four\n\
                    ##### C#\n\
                    ######\n";
        assert_eq!(
            heads(&outline(body, "Doc")),
            [
                ("one", 1, "One"),
                ("two", 2, "Two"),
                ("three", 3, "Three"),
                ("four", 4, "Four"),
                ("c", 5, "C#"),
                ("section", 6, ""),
            ]
        );
    }

    #[test]
    fn outline_ids_are_slugs_and_repeats_are_numbered() {
        let long = format!("a{}b", "é".repeat(49));
        assert_eq!(long.len(), 100);
        let body = format!(
            "## Tasks & Risks\n## Tasks & Risks\n## Überblick  Größe\n## !!!\n## {long}\n\
             ## Mixed_Case-Id\n## a\n## a\n## a-1\n## _top\n"
        );
        let sections = outline(&body, "Doc");
        let ids: Vec<&str> = sections.iter().map(|section| section.id.as_str()).collect();
        let cut = format!("a{}", "é".repeat(31));
        assert_eq!(cut.len(), 63, "64 bytes falls inside an é");
        assert_eq!(
            ids,
            [
                "tasks--risks",
                "tasks--risks-1",
                "überblick--größe",
                "section",
                cut.as_str(),
                "mixed_case-id",
                "a",
                "a-1",
                "a-1-1",
                "_top-1",
            ]
        );
    }

    #[test]
    fn a_section_spans_its_subsections_and_top_holds_the_preamble() {
        let body = "preamble\n\n# A\ntext\n## A1\nx\n### A1a\ny\n## A2\nz\n# B\nw\n";
        let at = |needle: &str| body.find(needle).expect(needle);
        let spans: Vec<(String, u8, usize, usize)> = outline(body, "The doc")
            .into_iter()
            .map(|section| (section.id, section.level, section.start, section.end))
            .collect();
        assert_eq!(
            spans,
            [
                ("_top".to_owned(), 0, 0, at("# A")),
                ("a".to_owned(), 1, at("# A"), at("# B")),
                ("a1".to_owned(), 2, at("## A1"), at("## A2")),
                ("a1a".to_owned(), 3, at("### A1a"), at("## A2")),
                ("a2".to_owned(), 2, at("## A2"), at("# B")),
                ("b".to_owned(), 1, at("# B"), body.len()),
            ]
        );
        assert_eq!(outline(body, "The doc")[0].title, "The doc");

        let blank = "\n  \n# A\nx\n";
        assert_eq!(heads(&outline(blank, "Doc")), [("a", 1, "A")]);

        let flat = "just text\nand more\n";
        assert_eq!(
            outline(flat, "Flat"),
            [Section {
                id: "_top".to_owned(),
                level: 0,
                title: "Flat".to_owned(),
                start: 0,
                end: flat.len(),
            }]
        );
        assert!(outline("", "Empty").is_empty());
    }

    #[tokio::test]
    async fn document_read_lists_kinds_without_a_kind() {
        let store = MemStore::demo();
        let DocumentRead::Kinds(kinds) = read(&store, &query("FEAT-1", None)).await else {
            panic!("expected the kinds");
        };
        assert_eq!(kinds.owner, "FEAT-1");
        let listed: Vec<(&str, i32, usize)> = kinds
            .documents
            .iter()
            .map(|view| (view.kind.as_str(), view.latest_version, view.versions))
            .collect();
        assert_eq!(listed, [("plan", 2, 2), ("prd", 1, 1)]);
        assert_eq!(kinds.documents[0].title, "Plan: TUI scaffold (revised)");
        assert!(
            matches!(&kinds.documents[0].author, Author::Agent { phase: Some(phase), .. } if phase == "plan"),
            "{:?}",
            kinds.documents[0].author
        );
        assert_eq!(kinds.documents[1].author, Author::Person);
    }

    #[tokio::test]
    async fn document_read_reads_the_latest_outline_and_inlines_a_short_body() {
        let store = MemStore::demo();
        let outline = outline_of(read(&store, &query("FEAT-1", Some("plan"))).await);
        let body =
            "# Plan: TUI scaffold (revised)\n\nDemo body for the plan document, version 2.\n";
        assert_eq!(
            outline,
            DocumentOutline {
                owner: "FEAT-1".to_owned(),
                kind: "plan".to_owned(),
                version: 2,
                latest: 2,
                title: "Plan: TUI scaffold (revised)".to_owned(),
                author: outline.author.clone(),
                bytes: body.len(),
                outline: vec![OutlineEntry {
                    id: "plan-tui-scaffold-revised".to_owned(),
                    level: 1,
                    title: "Plan: TUI scaffold (revised)".to_owned(),
                    bytes: body.len(),
                }],
                outline_truncated: false,
                outline_next: None,
                body: Some(body.to_owned()),
            }
        );
        assert!(
            matches!(&outline.author, Author::Agent { phase: Some(phase), .. } if phase == "plan"),
            "{:?}",
            outline.author
        );
        let json = serde_json::to_value(&outline).expect("serialises");
        assert!(json.get("outline_truncated").is_none(), "{json}");
    }

    #[tokio::test]
    async fn document_read_reads_a_named_version() {
        let store = MemStore::demo();
        let outline = outline_of(
            read(
                &store,
                &DocumentQuery {
                    version: Some(1),
                    ..query("FEAT-1", Some("plan"))
                },
            )
            .await,
        );
        assert_eq!((outline.version, outline.latest), (1, 2));
        assert_eq!(outline.title, "Plan: TUI scaffold");
        assert_eq!(
            outline.body.as_deref(),
            Some("# Plan: TUI scaffold\n\nDemo body for the plan document, version 1.\n")
        );
    }

    #[tokio::test]
    async fn document_read_of_the_session_item_by_default() {
        let store = MemStore::demo();
        let reach = platform(&store).await;
        let read = document_read(
            &store,
            &reach,
            Some(ids::HTUI_FEAT_1),
            &DocumentQuery {
                kind: Some("plan".to_owned()),
                ..DocumentQuery::default()
            },
        )
        .await
        .expect("the session item's plan");
        let outline = outline_of(read);
        assert_eq!((outline.owner.as_str(), outline.version), ("FEAT-1", 2));
    }

    #[tokio::test]
    async fn document_read_refuses_no_owner_without_an_item() {
        let store = MemStore::demo();
        assert_eq!(
            refused(&store, &DocumentQuery::default()).await,
            "invalid arguments: name an owner"
        );
    }

    #[tokio::test]
    async fn document_read_reads_owner_documents_by_slug() {
        let store = MemStore::demo();
        write_goals(&store, ids::PROJECT_SCOPE_PLATFORM, "Platform goals").await;
        write_goals(&store, ids::PROJECT_AGY, "Agy goals").await;

        let DocumentRead::Kinds(kinds) = read(&store, &query("@platform", None)).await else {
            panic!("expected the kinds");
        };
        assert_eq!(
            kinds,
            DocumentKinds {
                owner: "@platform".to_owned(),
                documents: vec![DocumentKindView {
                    kind: "goals".to_owned(),
                    latest_version: 1,
                    title: "Platform goals".to_owned(),
                    versions: 1,
                    author: Author::Person,
                }],
                kinds_truncated: false,
            }
        );
        let outline = outline_of(read(&store, &query("agy", Some("goals"))).await);
        assert_eq!(outline.owner, "agy");
        assert_eq!(outline.author, Author::Person);
        assert_eq!(outline.body.as_deref(), Some("# Agy goals\n\nShip it.\n"));
        let page = page_of(
            read(
                &store,
                &DocumentQuery {
                    section: Some("agy-goals".to_owned()),
                    ..query("agy", Some("goals"))
                },
            )
            .await,
        );
        assert_eq!(page.text, "# Agy goals\n\nShip it.\n");

        for owner in [
            "vulkan-tutorials",
            "nope",
            "vulkan-tutorials:FEAT-1",
            "NOPE-9",
        ] {
            assert_eq!(
                refused(&store, &query(owner, Some("goals"))).await,
                format!("out of scope: {owner} is not an item or project of this workspace"),
            );
        }
    }

    #[tokio::test]
    async fn document_read_pages_a_long_section_by_cursor_pinned_to_its_version() {
        let store = MemStore::demo();
        let mut body = "# Spec\n\nintro\n\n## Long\n".to_owned();
        for line in 0..400 {
            let text = format!("line {line:04} ");
            body.push_str(&text);
            body.push_str(&"x".repeat(99 - text.len()));
            body.push('\n');
        }
        body.push_str("## After\n\nend\n");
        let span =
            &body[body.find("## Long").expect("long")..body.find("## After").expect("after")];
        assert!(span.len() > 40_000);
        write_item_document(&store, ids::HTUI_FEAT_2, "spec", body.clone()).await;

        let first = page_of(
            read(
                &store,
                &DocumentQuery {
                    section: Some("long".to_owned()),
                    ..query("FEAT-2", Some("spec"))
                },
            )
            .await,
        );
        write_item_document(
            &store,
            ids::HTUI_FEAT_2,
            "spec",
            "# Spec\n\nrewritten\n".to_owned(),
        )
        .await;

        let mut pages = vec![first];
        while let Some(cursor) = pages.last().and_then(|page| page.next_cursor.clone()) {
            assert!(cursor.starts_with("s:1:"), "{cursor}");
            assert!(cursor.ends_with(":long"), "{cursor}");
            pages.push(page_of(
                read(
                    &store,
                    &DocumentQuery {
                        cursor: Some(cursor),
                        ..query("FEAT-2", Some("spec"))
                    },
                )
                .await,
            ));
        }
        assert!(pages.len() >= 3, "{} pages", pages.len());
        for page in &pages {
            assert_eq!(page.version, 1, "the cursor pins version 1");
            assert_eq!(page.section, "long");
            assert_eq!(page.title, "Long");
            assert!(page.text.len() <= SECTION_PAGE_BYTES);
            assert!(page.text.ends_with('\n'));
        }
        assert!(
            pages[..pages.len() - 1]
                .iter()
                .all(|page| page.text.len() > SECTION_PAGE_BYTES / 2)
        );
        let joined: String = pages.iter().map(|page| page.text.as_str()).collect();
        assert_eq!(joined, span);

        let latest = outline_of(read(&store, &query("FEAT-2", Some("spec"))).await);
        assert_eq!((latest.version, latest.latest), (2, 2));
    }

    #[tokio::test]
    async fn document_read_refuses_bad_kinds_versions_sections_and_cursors() {
        let store = MemStore::demo();
        write_item_document(&store, ids::HTUI_FEAT_2, "notes", "# É\n\nééé\n".to_owned()).await;
        let plan = || query("FEAT-1", Some("plan"));
        let cases = [
            (
                query("FEAT-1", Some("verdict")),
                "invalid arguments: FEAT-1 has no verdict document; its kinds: plan, prd",
            ),
            (
                query("FEAT-3", Some("plan")),
                "invalid arguments: FEAT-3 has no plan document; it has none",
            ),
            (
                DocumentQuery {
                    version: Some(3),
                    ..plan()
                },
                "invalid arguments: FEAT-1's plan has versions 1 to 2",
            ),
            (
                DocumentQuery {
                    version: Some(0),
                    ..plan()
                },
                "invalid arguments: FEAT-1's plan has versions 1 to 2",
            ),
            (
                DocumentQuery {
                    section: Some("nope".to_owned()),
                    ..plan()
                },
                "invalid arguments: FEAT-1's plan v2 has no section nope",
            ),
            (
                DocumentQuery {
                    section: Some("nope".to_owned()),
                    version: Some(1),
                    ..plan()
                },
                "invalid arguments: FEAT-1's plan v1 has no section nope",
            ),
            (
                DocumentQuery {
                    cursor: Some("s:2:0:plan-tui-scaffold-revised".to_owned()),
                    section: Some("plan-tui-scaffold-revised".to_owned()),
                    ..plan()
                },
                "invalid arguments: a cursor carries its section and version",
            ),
            (
                DocumentQuery {
                    cursor: Some("s:2:0:plan-tui-scaffold-revised".to_owned()),
                    version: Some(2),
                    ..plan()
                },
                "invalid arguments: a cursor carries its section and version",
            ),
        ];
        for (query, text) in cases {
            assert_eq!(refused(&store, &query).await, text, "{query:?}");
        }
        for cursor in [
            "garbage",
            "s:2:0",
            "s:2:0:",
            "s:x:0:plan-tui-scaffold-revised",
            "s:2:-1:plan-tui-scaffold-revised",
            "s:9:0:plan-tui-scaffold-revised",
            "s:2:0:nope",
            "s:2:999999:plan-tui-scaffold-revised",
        ] {
            assert_eq!(
                refused(
                    &store,
                    &DocumentQuery {
                        cursor: Some(cursor.to_owned()),
                        ..plan()
                    }
                )
                .await,
                "invalid arguments: unknown cursor",
                "{cursor}"
            );
        }
        let notes = |cursor: &str| DocumentQuery {
            cursor: Some(cursor.to_owned()),
            ..query("FEAT-2", Some("notes"))
        };
        assert_eq!(
            refused(&store, &notes("s:1:3:é")).await,
            "invalid arguments: unknown cursor",
            "byte 3 lies inside the É"
        );
        assert_eq!(
            page_of(read(&store, &notes("s:1:2:é")).await).text,
            "É\n\nééé\n"
        );
    }

    #[tokio::test]
    async fn document_read_answers_stay_within_the_read_budget() {
        let store = MemStore::demo();
        let mut body = String::new();
        for heading in 0..400 {
            let line = format!("## {heading:03} {}\n", "h".repeat(112));
            assert_eq!(line.len(), 120);
            body.push_str(&line);
        }
        write_item_document(&store, ids::HTUI_FEAT_2, "headings", body).await;
        let outline = outline_of(read(&store, &query("FEAT-2", Some("headings"))).await);
        assert_eq!(outline.outline.len(), OUTLINE_MAX);
        assert!(outline.outline_truncated);
        assert_eq!(outline.body, None, "48000 bytes is not inlined");
        assert!(json_len(&outline) <= READ_BUDGET, "{}", json_len(&outline));
        let section = outline.outline[0].id.clone();
        let page = page_of(
            read(
                &store,
                &DocumentQuery {
                    section: Some(section),
                    ..query("FEAT-2", Some("headings"))
                },
            )
            .await,
        );
        assert!(json_len(&page) <= READ_BUDGET, "{}", json_len(&page));

        // Text that serialises at six bytes a byte still pages under the budget.
        let escaped = format!("# Escaped\n{}\n", "\u{1}".repeat(3 * SECTION_PAGE_BYTES));
        write_item_document(&store, ids::HTUI_FEAT_2, "escaped", escaped.clone()).await;
        let mut cursor = None;
        let mut joined = String::new();
        loop {
            let page = page_of(
                read(
                    &store,
                    &DocumentQuery {
                        section: cursor.is_none().then(|| "escaped".to_owned()),
                        cursor: cursor.clone(),
                        ..query("FEAT-2", Some("escaped"))
                    },
                )
                .await,
            );
            assert!(json_len(&page) <= READ_BUDGET, "{}", json_len(&page));
            joined.push_str(&page.text);
            cursor = page.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(joined, escaped);
        let escaped_outline = outline_of(read(&store, &query("FEAT-2", Some("escaped"))).await);
        assert!(json_len(&escaped_outline) <= READ_BUDGET);
    }

    async fn write_titled(store: &MemStore, kind: &str, title: String, body: String) {
        WriteStore::write_document(
            store,
            NewDocument {
                id: DocumentId::new(),
                item_id: ids::HTUI_FEAT_2,
                kind: kind.to_owned(),
                title,
                body,
                produced_by_step_id: None,
                created_by: ids::USER,
                created_at: demo_at(6, 0),
            },
        )
        .await
        .expect("an item document");
    }

    /// Every page of FEAT-2's `kind` section `section`, by cursor.
    async fn pages(store: &MemStore, kind: &str, section: &str) -> Vec<SectionPage> {
        let mut pages: Vec<SectionPage> = Vec::new();
        loop {
            let cursor = pages.last().and_then(|page| page.next_cursor.clone());
            if !pages.is_empty() && cursor.is_none() {
                return pages;
            }
            let query = DocumentQuery {
                section: cursor.is_none().then(|| section.to_owned()),
                cursor,
                ..query("FEAT-2", Some(kind))
            };
            pages.push(page_of(read(store, &query).await));
        }
    }

    fn joined(pages: &[SectionPage]) -> String {
        pages.iter().map(|page| page.text.as_str()).collect()
    }

    /// R1 L-3: CommonMark's fences: a close needs a run at least as long and blanks after it; a
    /// backtick in a backtick fence's info string makes no fence; a tab after `#` is a heading.
    #[test]
    fn fences_follow_commonmark_and_a_tab_opens_a_heading() {
        let body = "```rust\n# fenced\n``` not a close\n# still fenced\n````\n# After\n\
                    ``` `inline` ```\n# Inline\n~~~ info `ok`\n# tilde\n~~~\n\
                    ~~~~\n~~~\n# in tilde\n~~~~  \n#\tTabbed\n";
        assert_eq!(
            heads(&outline(body, "Doc")),
            [
                ("_top", 0, "Doc"),
                ("after", 1, "After"),
                ("inline", 1, "Inline"),
                ("tabbed", 1, "Tabbed"),
            ]
        );
    }

    /// R1 M-2: a 60 KiB title is cut to one line on the outline and the kinds; a kinds list past
    /// the budget is cut and marked.
    #[tokio::test]
    async fn titles_are_capped_and_the_kinds_list_fits_the_read_budget() {
        let store = MemStore::demo();
        let huge = "T".repeat(60 * 1024);
        write_titled(&store, "huge", huge, "# Huge\n\nshort\n".to_owned()).await;
        let outline = outline_of(read(&store, &query("FEAT-2", Some("huge"))).await);
        assert!(
            outline.title.len() <= TITLE_BYTES,
            "{}",
            outline.title.len()
        );
        assert!(json_len(&outline) <= READ_BUDGET, "{}", json_len(&outline));
        let kinds = |read: DocumentRead| match read {
            DocumentRead::Kinds(kinds) => kinds,
            other => panic!("expected the kinds, got {other:?}"),
        };
        let listed = kinds(read(&store, &query("FEAT-2", None)).await);
        let entry = listed
            .documents
            .iter()
            .find(|view| view.kind == "huge")
            .expect("the huge kind");
        assert!(entry.title.len() <= TITLE_BYTES, "{}", entry.title.len());
        assert!(!listed.kinds_truncated);
        assert!(json_len(&listed) <= READ_BUDGET, "{}", json_len(&listed));

        // Titles that escape at six bytes a byte: 200 kinds pass the budget.
        for n in 0..200 {
            write_titled(
                &store,
                &format!("k{n:03}"),
                "\u{1}".repeat(1024),
                "x\n".to_owned(),
            )
            .await;
        }
        let listed = kinds(read(&store, &query("FEAT-2", None)).await);
        assert!(listed.kinds_truncated);
        assert!(listed.documents.len() < 200, "{}", listed.documents.len());
        assert!(json_len(&listed) <= READ_BUDGET, "{}", json_len(&listed));
        let json = serde_json::to_value(&listed).expect("serialises");
        assert_eq!(json["kinds_truncated"], true);
    }

    /// R1 L-2: `outline_next` names the last entry of a cut outline; `outline_from` goes on after
    /// it, until every section was listed.
    #[tokio::test]
    async fn outline_from_reads_the_sections_past_the_outline_cap() {
        let store = MemStore::demo();
        let body: String = (0..400).map(|n| format!("## Heading {n:03}\n")).collect();
        write_item_document(&store, ids::HTUI_FEAT_2, "many", body).await;
        let many = || query("FEAT-2", Some("many"));
        let mut ids = Vec::new();
        let mut from = None;
        let mut reads = 0;
        loop {
            let outline = outline_of(
                read(
                    &store,
                    &DocumentQuery {
                        outline_from: from.clone(),
                        ..many()
                    },
                )
                .await,
            );
            reads += 1;
            ids.extend(outline.outline.iter().map(|entry| entry.id.clone()));
            assert_eq!(outline.outline_truncated, outline.outline_next.is_some());
            assert_eq!(
                outline.outline_next.as_ref(),
                outline.outline_truncated.then(|| ids.last()).flatten(),
            );
            from = outline.outline_next;
            if from.is_none() {
                break;
            }
        }
        assert_eq!(reads, 3);
        let every: Vec<String> = (0..400).map(|n| format!("heading-{n:03}")).collect();
        assert_eq!(ids, every);

        for (query, text) in [
            (
                DocumentQuery {
                    outline_from: Some("nope".to_owned()),
                    ..many()
                },
                "invalid arguments: FEAT-2's many v1 has no section nope",
            ),
            (
                DocumentQuery {
                    outline_from: Some("heading-001".to_owned()),
                    section: Some("heading-001".to_owned()),
                    ..many()
                },
                "invalid arguments: outline_from goes on with an outline, not a section",
            ),
            (
                DocumentQuery {
                    outline_from: Some("heading-001".to_owned()),
                    ..query("FEAT-2", None)
                },
                "invalid arguments: name a kind",
            ),
        ] {
            assert_eq!(refused(&store, &query).await, text, "{query:?}");
        }
    }

    /// R1 L-8: entries whose titles escape fill the budget before [`OUTLINE_MAX`].
    #[tokio::test]
    async fn an_outline_is_cut_by_the_budget_before_its_cap() {
        let store = MemStore::demo();
        let body: String = (0..120)
            .map(|n| format!("## {n:03} {}\n", "\u{1}".repeat(300)))
            .collect();
        write_item_document(&store, ids::HTUI_FEAT_2, "quotes", body).await;
        let outline = outline_of(read(&store, &query("FEAT-2", Some("quotes"))).await);
        assert!(outline.outline_truncated);
        assert!(outline.outline.len() < 120, "{}", outline.outline.len());
        assert_eq!(
            outline.outline_next.as_deref(),
            outline.outline.last().map(|entry| entry.id.as_str())
        );
        assert!(json_len(&outline) <= READ_BUDGET, "{}", json_len(&outline));
    }

    /// R1 M-1: a long line pages after its last byte no credential holds, so a credential that
    /// would cross the edge starts the next page whole.
    #[tokio::test]
    async fn a_page_backs_off_to_a_byte_no_credential_holds() {
        let store = MemStore::demo();
        let key = format!("sk-ant-api03-{}", "Q7".repeat(20));
        // The key starts 20 bytes before the first page's window ends.
        let mut filler = "word ".repeat(SECTION_PAGE_BYTES / 5);
        filler.truncate(SECTION_PAGE_BYTES - 20 - "# Key\n".len() - 1);
        filler.push(' ');
        let body = format!("# Key\n{filler}{key} tail\n");
        write_item_document(&store, ids::HTUI_FEAT_2, "spaced", body.clone()).await;
        let pages = pages(&store, "spaced", "key").await;
        assert_eq!(joined(&pages), body);
        assert!(pages[0].text.ends_with(' '));
        assert!(!pages[0].text.contains("sk-"), "no part of the key");
        assert!(pages[1].text.starts_with(&key));
    }

    /// R1 M-1: a line of token bytes only is cut inside a credential; the edge check withholds
    /// both pages at that edge, and the rest stand.
    #[tokio::test]
    async fn a_credential_across_a_page_edge_is_withheld_on_both_sides() {
        let store = MemStore::demo();
        let key = format!("sk-ant-api03-{}", "Q7".repeat(20));
        // The heading's newline ends the first page; the key starts 20 bytes before the second
        // page's window ends.
        let filler = "a".repeat(SECTION_PAGE_BYTES - 20 - 1);
        let body = format!("# Key\n{filler}.{key}aaaa\n");
        write_item_document(&store, ids::HTUI_FEAT_2, "dense", body.clone()).await;
        let mut pages = pages(&store, "dense", "key").await;
        assert_eq!(joined(&pages), body);
        assert_eq!(pages.len(), 3);
        assert!(
            pages[1].text.contains("sk-ant-api03-"),
            "the cut is in the key"
        );

        let scrubber = MinimalScrubber::new([]);
        for page in &mut pages {
            page.withhold_split_secrets(&scrubber);
        }
        assert_eq!(pages[0].text, "# Key\n");
        let withheld = "[withheld: it matched credential rule anthropic_api_key]";
        assert_eq!(
            (pages[1].text.as_str(), pages[2].text.as_str()),
            (withheld, withheld)
        );
        assert!(pages.iter().all(|page| !page.text.contains("Q7")));
        assert!(pages[1].next_cursor.is_some(), "the paging stands");
    }

    /// R1 M-1 (fix round): a credential that is also a known secret, cut inside a line of token
    /// bytes, is withheld on both sides of the edge wherever the cut lands. The scrubber masks it
    /// whole, so only the side that holds its prefix is refused; the side with its tail is not.
    #[tokio::test]
    async fn a_known_credential_across_a_page_edge_is_never_returned_in_clear() {
        let store = MemStore::demo();
        let key = format!("sk-ant-api03-{}", "Zx9".repeat(30));
        let scrubber = MinimalScrubber::new([key.clone()]);
        for shift in 0..=key.len() + 8 {
            let kind = format!("dense{shift}");
            let filler = "a".repeat(SECTION_PAGE_BYTES - shift - 1);
            let body = format!("# K\n{filler}.{key}aaaa\n");
            write_item_document(&store, ids::HTUI_FEAT_2, &kind, body.clone()).await;
            let mut pages = pages(&store, &kind, "k").await;
            assert_eq!(joined(&pages), body, "shift {shift}");
            for page in &mut pages {
                page.withhold_split_secrets(&scrubber);
                // The tool's leaf scrub, as `document_read` runs it after the edge check.
                let mut text = Value::String(page.text.clone());
                if let Err(unmasked) = scrubber.scrub(&mut text) {
                    text = Value::String(super::super::withheld(unmasked.rule));
                }
                assert!(
                    !text.as_str().is_some_and(|text| text.contains("x9Z")),
                    "shift {shift}: the key's tail in clear: {text}"
                );
            }
        }
    }

    /// R1 M-1 (fix round), M3 R1 L2: a hand-written cursor that starts a page inside a token run
    /// (here a known credential) is a page boundary this read never hands out: it is refused, so
    /// no page starts on a credential's tail. One at the run's start still reads.
    #[tokio::test]
    async fn a_cursor_inside_a_token_run_is_refused() {
        let store = MemStore::demo();
        let key = format!("sk-ant-api03-{}", "Zx9".repeat(30));
        let body = format!("# E\nwords {key} more\n");
        write_item_document(&store, ids::HTUI_FEAT_2, "spaced", body).await;
        let at = |offset: usize| DocumentQuery {
            cursor: Some(format!("s:1:{offset}:e")),
            ..query("FEAT-2", Some("spaced"))
        };
        for offset in [11, 37, 4 + 6 + key.len() - 1] {
            assert_eq!(
                refused(&store, &at(offset)).await,
                "invalid arguments: unknown cursor",
                "offset {offset}"
            );
        }
        let page = page_of(read(&store, &at(10)).await);
        assert!(
            page.text.starts_with("sk-ant-api03-"),
            "a run's start reads"
        );
    }

    /// M3 R1 L2: a JWT longer than the 256 bytes an edge used to look at, cut by a page edge
    /// inside a line of token bytes, wherever the edge lands in it: the edge's context widens to
    /// the whole run, so no page shows any part of it in clear.
    #[tokio::test]
    async fn a_long_jwt_across_a_page_edge_is_withheld_on_both_sides() {
        let store = MemStore::demo();
        let jwt = format!(
            "eyJ{}.eyJ{}.{}",
            "Q7".repeat(165),
            "Q7".repeat(165),
            "Q7".repeat(15)
        );
        assert!(jwt.len() > 690, "{}", jwt.len());
        let scrubber = MinimalScrubber::new([]);
        for shift in (0..=jwt.len() + 8).step_by(7) {
            let kind = format!("jwt{shift}");
            let filler = "a".repeat(SECTION_PAGE_BYTES - shift - 1);
            let body = format!("# K\n{filler}.{jwt}aaaa\n");
            write_item_document(&store, ids::HTUI_FEAT_2, &kind, body.clone()).await;
            let mut pages = pages(&store, &kind, "k").await;
            assert_eq!(joined(&pages), body, "shift {shift}");
            for page in &mut pages {
                page.withhold_split_secrets(&scrubber);
                // The tool's leaf scrub, as `document_read` runs it after the edge check.
                let mut text = Value::String(page.text.clone());
                if let Err(unmasked) = scrubber.scrub(&mut text) {
                    text = Value::String(super::super::withheld(unmasked.rule));
                }
                assert!(
                    !text.as_str().is_some_and(|text| text.contains("Q7")),
                    "shift {shift}: part of the JWT in clear: {text}"
                );
            }
        }
    }

    /// R1 M-1: a known secret the back-off splits at its space is withheld on both pages.
    #[tokio::test]
    async fn a_known_secret_across_a_page_edge_is_withheld() {
        let store = MemStore::demo();
        let secret = "open sesame phrase";
        // `open se|same`: the window ends inside `sesame`, the cut backs off to its space.
        let mut filler = "word ".repeat(SECTION_PAGE_BYTES / 5);
        filler.truncate(SECTION_PAGE_BYTES - 7 - "# K\n".len() - 1);
        filler.push(' ');
        let body = format!("# K\n{filler}{secret} tail\n");
        write_item_document(&store, ids::HTUI_FEAT_2, "phrase", body.clone()).await;
        let mut split = pages(&store, "phrase", "k").await;
        assert_eq!(joined(&split), body);
        assert!(split[0].text.ends_with("open "));
        assert!(split[1].text.starts_with("sesame"));
        let mut again = split.clone();

        let scrubber = MinimalScrubber::new([secret.to_owned()]);
        for page in &mut split {
            page.withhold_split_secrets(&scrubber);
        }
        let withheld = "[withheld: it matched credential rule known_secret]";
        assert_eq!(
            (split[0].text.as_str(), split[1].text.as_str()),
            (withheld, withheld)
        );

        let clean = MinimalScrubber::new(["not in the text".to_owned()]);
        again[0].withhold_split_secrets(&clean);
        assert!(
            again[0].text.ends_with("open "),
            "no secret: the page stands"
        );
    }
}
