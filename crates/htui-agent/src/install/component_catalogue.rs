//! MOD-117 M1: the component catalogue's update (plan D7, D9, D12): the published file, the
//! registry tags of each bundled kind, and the apply that merges both into the store.
//!
//! It lives in `htui-agent` so every process that holds an [`Installer`] (the TUI's agent runtime,
//! `htui-mcp`, `htui-worker`) can run it, and it goes through `install/http.rs`, still the one
//! `src` file that names the HTTP client. Nothing here names a kind, an image or a registry: the
//! kinds are the catalogue's, the registries are whatever their images name, and every registry
//! is read the one OCI way (`/v2/<repo>/tags/list`, an anonymous bearer token on a `401`, `Link`
//! pages).

use std::collections::BTreeMap;
use std::task::Poll;

use htui_core::model::component_kind::{bundled, merge};
use htui_core::model::ids::ComponentKindId;
use htui_core::model::{
    COMPONENT_SPEC_FORMAT, CataloguePlan, CatalogueSource, CatalogueSourceUsed,
    CatalogueUpdateReport, ComponentCatalogue, ComponentCatalogueUpdate, ComponentKind,
    ComponentKindSpec, ImageRef, KindOrigin, PUBLISHED_CATALOGUE_URL, parse_catalogue,
};
use htui_core::store::{ComponentKindStore, StoreError};
use url::Url;

use super::Installer;

/// The most tag list pages one image's read asks for (plan D7): the first and nine `next` links.
const MAX_TAG_PAGES: usize = 10;

/// The most images an update reads at once (plan D7).
const TAG_READS_AT_ONCE: usize = 4;

/// What a tag list request asks for.
const TAG_LIST_ACCEPT: &str = "application/json";

/// The published catalogue file at `url`, as text (plan D9).
///
/// Bounded as every small document this installer reads (4 MiB); any non-2xx status is an error.
///
/// # Errors
///
/// A sentence: the transport's failure, the status, the size, or a body that is not UTF-8.
pub async fn published_catalogue(installer: &Installer, url: &str) -> Result<String, String> {
    let bytes = installer
        .http()
        .get_small(url, None)
        .await
        .map_err(|error| error.message)?;
    String::from_utf8(bytes).map_err(|_| format!("{url} answered a file that is not UTF-8 text"))
}

/// Every tag of `image`'s repository, in the order the registry lists them (plan D7);
/// filtering is the merge's.
///
/// The API host resolves through [`InstallConfig::registry_hosts`](super::InstallConfig), else
/// `https://<host>`. A `401` with a bearer challenge gets one anonymous token from its realm
/// (followed only when it is `https://`, or on the base's own scheme and host) and one retry;
/// `next` links are followed for at most ten pages, and only on the base's own
/// origin, where the token may go. No other retry.
///
/// # Errors
///
/// One sentence naming the image: the transport's failure, `registry answered <status>`,
/// `no token from <realm>`, `refused token realm <url>`, or `not a tag list`.
pub async fn registry_tags(installer: &Installer, image: &ImageRef) -> Result<Vec<String>, String> {
    let name = image_name(image);
    let base = installer
        .config()
        .registry_hosts
        .get(&image.api_host)
        .cloned()
        .unwrap_or_else(|| format!("https://{}", image.api_host));
    let first = format!(
        "{}/v2/{}/tags/list?n=1000",
        base.trim_end_matches('/'),
        image.repository
    );
    let origin = Url::parse(&first)
        .map_err(|error| format!("{name}: {first} is not a URL: {error}"))?
        .origin();
    let http = installer.http();
    let mut url = first;
    let mut bearer: Option<String> = None;
    let mut asked_for_token = false;
    let mut tags = Vec::new();
    let mut pages = 0;
    loop {
        let response = http
            .get_oci(&url, bearer.as_deref(), Some(TAG_LIST_ACCEPT))
            .await
            .map_err(|error| format!("{name}: {}", error.message))?;
        if response.status == 401
            && !asked_for_token
            && let Some((realm, params)) = response
                .www_authenticate
                .as_deref()
                .and_then(bearer_challenge)
        {
            asked_for_token = true;
            bearer = Some(anonymous_token(installer, &name, &origin, &realm, &params).await?);
            continue;
        }
        if !(200..300).contains(&response.status) {
            return Err(format!("{name}: registry answered {}", response.status));
        }
        tags.extend(tag_list(&response.body).ok_or_else(|| format!("{name}: not a tag list"))?);
        pages += 1;
        if pages >= MAX_TAG_PAGES {
            break;
        }
        let Some(next) = response
            .link
            .as_deref()
            .and_then(|link| next_link(link, &url))
        else {
            break;
        };
        if Url::parse(&next).map(|next| next.origin()).ok() != Some(origin.clone()) {
            break;
        }
        url = next;
    }
    Ok(tags)
}

/// Runs an update over `store` (plan D9, D12): the published file when a URL is set and its file
/// reads and validates, else the bundled file with the reason; then the registry tags of every
/// bundled kind with a `tag_pattern`, each failure kept beside its slug; then one
/// [`apply_component_catalogue`](ComponentKindStore::apply_component_catalogue).
///
/// The tags are read for the spec the apply writes: a dry [`merge`] with no tags says what each
/// kind becomes (the file's spec, a field-wise merge of an edited one, or the stored spec when
/// the file is skipped), and a conflicted kind, which the apply leaves as it is, is not read.
/// At most [`TAG_READS_AT_ONCE`] images are read at once, under one
/// [`catalogue_tags_deadline`](super::InstallConfig::catalogue_tags_deadline) for them all.
///
/// # Errors
///
/// Whatever the store reports. A file or a registry that cannot be read is in the report, never
/// an error.
pub async fn update_component_catalogue<S: ComponentKindStore>(
    installer: &Installer,
    store: &S,
) -> Result<CatalogueUpdateReport, StoreError> {
    let state = store.component_catalogue_state().await?;
    let url = state
        .as_ref()
        .and_then(|state| state.url.clone())
        .or_else(|| PUBLISHED_CATALOGUE_URL.map(str::to_owned));
    let (file, source, used) = choose_file(installer, url).await;

    let current = store.component_kinds().await?;
    let dry = merge(
        &current,
        state.as_ref(),
        &ComponentCatalogueUpdate {
            file: file.clone(),
            source,
            tags: BTreeMap::new(),
        },
        ComponentKindId::new,
    );
    let (tags, tag_failures) = read_tags(installer, queried_specs(&current, &dry)).await;

    let outcome = store
        .apply_component_catalogue(ComponentCatalogueUpdate { file, source, tags })
        .await?;
    Ok(CatalogueUpdateReport {
        used,
        outcome,
        tag_failures,
    })
}

/// The spec each kind is about to have, by slug, for the kinds whose tags an update reads: every
/// bundled kind a newer htui did not write and the merge did not leave conflicted, each with its
/// rewrite or insert in `plan`, else its stored spec.
fn queried_specs(
    current: &[ComponentKind],
    plan: &CataloguePlan,
) -> BTreeMap<String, ComponentKindSpec> {
    let conflicted = |slug: &str| plan.outcome.conflicted.iter().any(|each| each == slug);
    let mut queried = BTreeMap::new();
    for row in current {
        if row.origin != KindOrigin::Bundled
            || row.spec_format > COMPONENT_SPEC_FORMAT
            || conflicted(&row.slug)
        {
            continue;
        }
        let spec = plan
            .updates
            .iter()
            .find(|update| update.id == row.id)
            .map_or(&row.spec, |update| &update.spec);
        queried.insert(row.slug.clone(), spec.clone());
    }
    for insert in &plan.inserts {
        queried.insert(insert.slug.clone(), insert.spec.clone());
    }
    queried
}

/// The registry tags of each spec with a `tag_pattern`, by slug, and `(slug, why)` for each read
/// that failed: at most [`TAG_READS_AT_ONCE`] at once, and any not done by the installer's
/// [`catalogue_tags_deadline`](super::InstallConfig::catalogue_tags_deadline) a failure
/// `<image>: no answer within <n> s`.
async fn read_tags(
    installer: &Installer,
    specs: BTreeMap<String, ComponentKindSpec>,
) -> (BTreeMap<String, Vec<String>>, Vec<(String, String)>) {
    let mut tags = BTreeMap::new();
    let mut failures = BTreeMap::new();
    let mut waiting = Vec::new();
    for (slug, spec) in specs {
        if spec.tag_pattern.is_none() {
            continue;
        }
        let Some(container) = spec.containers.first() else {
            continue;
        };
        match ImageRef::parse(&container.image) {
            Ok(image) => waiting.push((
                slug,
                image_name(&image),
                Box::pin(read_image(installer, image)),
            )),
            Err(error) => {
                failures.insert(slug, error);
            }
        }
    }

    let deadline = installer.config().catalogue_tags_deadline;
    let mut waiting = waiting.into_iter();
    let mut running = Vec::new();
    let sleep = tokio::time::sleep(deadline);
    tokio::pin!(sleep);
    std::future::poll_fn(|cx| {
        loop {
            while running.len() < TAG_READS_AT_ONCE {
                let Some(read) = waiting.next() else { break };
                running.push(read);
            }
            if running.is_empty() {
                return Poll::Ready(());
            }
            let before = running.len();
            running.retain_mut(|(slug, _, read)| match read.as_mut().poll(cx) {
                Poll::Ready(Ok(read)) => {
                    tags.insert(slug.clone(), read);
                    false
                }
                Poll::Ready(Err(error)) => {
                    failures.insert(slug.clone(), error);
                    false
                }
                Poll::Pending => true,
            });
            if running.len() == before {
                break;
            }
        }
        sleep.as_mut().poll(cx)
    })
    .await;
    for (slug, name, _) in running.into_iter().chain(waiting) {
        failures.insert(
            slug,
            format!("{name}: no answer within {} s", deadline.as_secs_f64()),
        );
    }
    (tags, failures.into_iter().collect())
}

/// One image's tags, owning the image so every read is the same future type.
async fn read_image(installer: &Installer, image: ImageRef) -> Result<Vec<String>, String> {
    registry_tags(installer, &image).await
}

/// The file an update applies, where it came from, and what the report says about it.
async fn choose_file(
    installer: &Installer,
    url: Option<String>,
) -> (ComponentCatalogue, CatalogueSource, CatalogueSourceUsed) {
    let fallback = |reason: String| {
        let file = bundled().clone();
        let used = CatalogueSourceUsed::Bundled {
            revision: file.revision,
            reason,
        };
        (file, CatalogueSource::Bundled, used)
    };
    let Some(url) = url else {
        return fallback("no published catalogue URL is set".to_owned());
    };
    let text = match published_catalogue(installer, &url).await {
        Ok(text) => text,
        Err(error) => {
            return fallback(format!(
                "the published catalogue could not be read: {error}"
            ));
        }
    };
    match parse_catalogue(&text) {
        Ok(file) => {
            let used = CatalogueSourceUsed::Published {
                url,
                revision: file.revision,
            };
            (file, CatalogueSource::Published, used)
        }
        Err(error) => fallback(format!("the published catalogue is not valid: {error}")),
    }
}

/// The token a `401`'s challenge offers anonymously: `GET <realm>?<params>` with no header
/// beyond the anonymous request's, read from `token` or `access_token`.
async fn anonymous_token(
    installer: &Installer,
    name: &str,
    origin: &url::Origin,
    realm: &str,
    params: &[(String, String)],
) -> Result<String, String> {
    let refused = || format!("{name}: refused token realm {realm}");
    let mut token_url = Url::parse(realm).map_err(|_| refused())?;
    if token_url.scheme() != "https" && token_url.origin() != *origin {
        return Err(refused());
    }
    if !params.is_empty() {
        let mut query = token_url.query_pairs_mut();
        for (key, value) in params {
            query.append_pair(key, value);
        }
    }
    let no_token = || format!("{name}: no token from {realm}");
    let response = installer
        .http()
        .get_oci(token_url.as_str(), None, None)
        .await
        .map_err(|error| format!("{}: {}", no_token(), error.message))?;
    if !(200..300).contains(&response.status) {
        return Err(no_token());
    }
    let body: serde_json::Value = serde_json::from_slice(&response.body).map_err(|_| no_token())?;
    ["token", "access_token"]
        .into_iter()
        .find_map(|field| body.get(field).and_then(serde_json::Value::as_str))
        .filter(|token| !token.is_empty())
        .map(str::to_owned)
        .ok_or_else(no_token)
}

/// A tag list body's tags: an object whose `tags` is an array of strings, or `null` (an empty
/// repository on some registries).
fn tag_list(body: &[u8]) -> Option<Vec<String>> {
    let value: serde_json::Value = serde_json::from_slice(body).ok()?;
    match value.as_object()?.get("tags")? {
        serde_json::Value::Null => Some(Vec::new()),
        serde_json::Value::Array(tags) => tags
            .iter()
            .map(|tag| tag.as_str().map(str::to_owned))
            .collect(),
        _ => None,
    }
}

/// The image as a person wrote it: `postgres` for Docker Hub's `library/postgres`, the
/// repository alone elsewhere on Docker Hub, `<registry>/<repository>` on any other registry.
fn image_name(image: &ImageRef) -> String {
    if image.registry == "docker.io" {
        image
            .repository
            .strip_prefix("library/")
            .unwrap_or(&image.repository)
            .to_owned()
    } else {
        format!("{}/{}", image.registry, image.repository)
    }
}

/// A `WWW-Authenticate` bearer challenge's realm and its other parameters, in order, names
/// lowercased (RFC 6750 §3): `Bearer realm="…",service="…",scope="…"`. A quoted value may hold
/// commas and `\`-escaped quotes. `None` for another scheme or a challenge without a realm.
fn bearer_challenge(header: &str) -> Option<(String, Vec<(String, String)>)> {
    let header = header.trim();
    let (scheme, rest) = header.split_once(char::is_whitespace)?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let mut chars = rest.chars().peekable();
    let mut realm = None;
    let mut params = Vec::new();
    loop {
        while chars.next_if(|c| c.is_whitespace() || *c == ',').is_some() {}
        if chars.peek().is_none() {
            break;
        }
        let mut key = String::new();
        while let Some(c) = chars.next_if(|c| *c != '=' && *c != ',') {
            key.push(c);
        }
        if chars.next_if_eq(&'=').is_none() {
            continue;
        }
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        let mut value = String::new();
        if chars.next_if_eq(&'"').is_some() {
            while let Some(c) = chars.next() {
                match c {
                    '"' => break,
                    '\\' => value.extend(chars.next()),
                    c => value.push(c),
                }
            }
        } else {
            while let Some(c) = chars.next_if(|c| *c != ',') {
                value.push(c);
            }
            value = value.trim_end().to_owned();
        }
        let key = key.trim().to_ascii_lowercase();
        if key == "realm" {
            realm = Some(value);
        } else if !key.is_empty() {
            params.push((key, value));
        }
    }
    Some((realm?, params))
}

/// The `rel="next"` target of a `Link` header (RFC 8288), resolved against `base` (the page that
/// carried it), so a relative `</v2/…>` works. `None` when no link is `next` or it does not
/// resolve.
fn next_link(header: &str, base: &str) -> Option<String> {
    let mut rest = header;
    while let Some(open) = rest.find('<') {
        let after = &rest[open + 1..];
        let close = after.find('>')?;
        let target = &after[..close];
        let params_end = after[close..]
            .find('<')
            .map_or(after.len(), |at| close + at);
        let params = &after[close + 1..params_end];
        rest = &after[params_end..];
        let next = params.split(';').any(|param| {
            param.split_once('=').is_some_and(|(key, value)| {
                key.trim().eq_ignore_ascii_case("rel")
                    && value
                        .trim()
                        .trim_end_matches(',')
                        .trim_end()
                        .trim_matches('"')
                        .split_whitespace()
                        .any(|rel| rel.eq_ignore_ascii_case("next"))
            })
        });
        if next {
            return Url::parse(base).ok()?.join(target).ok().map(String::from);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{bearer_challenge, next_link};

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn bearer_challenges_parse() {
        // Docker Hub's shape.
        assert_eq!(
            bearer_challenge(
                r#"Bearer realm="https://auth.docker.io/token",service="registry.docker.io",scope="repository:library/postgres:pull""#
            ),
            Some((
                "https://auth.docker.io/token".to_owned(),
                pairs(&[
                    ("service", "registry.docker.io"),
                    ("scope", "repository:library/postgres:pull"),
                ])
            ))
        );
        // ghcr's shape, with a comma inside a quoted value and spaces after the separators.
        assert_eq!(
            bearer_challenge(
                r#"Bearer realm="https://ghcr.io/token", service="ghcr.io", scope="repository:acme/tool:pull,push""#
            ),
            Some((
                "https://ghcr.io/token".to_owned(),
                pairs(&[
                    ("service", "ghcr.io"),
                    ("scope", "repository:acme/tool:pull,push"),
                ])
            ))
        );
        // The scheme is case-insensitive, a parameter name too, an escaped quote is kept, and a
        // token value need not be quoted.
        assert_eq!(
            bearer_challenge(r#"bearer Realm="https://a.example/t?x=\"y\"",service=plain"#),
            Some((
                r#"https://a.example/t?x="y""#.to_owned(),
                pairs(&[("service", "plain")])
            ))
        );
        // Not a bearer challenge, or one without a realm.
        assert_eq!(bearer_challenge(r#"Basic realm="registry""#), None);
        assert_eq!(bearer_challenge(r#"Bearer service="x""#), None);
        assert_eq!(bearer_challenge("Bearer"), None);
        assert_eq!(bearer_challenge(""), None);
    }

    #[test]
    fn next_links_parse() {
        let base = "https://ghcr.io/v2/acme/tool/tags/list?n=1000";
        // Absolute.
        assert_eq!(
            next_link(
                r#"<https://ghcr.io/v2/acme/tool/tags/list?last=v9&n=1000>; rel="next""#,
                base
            ),
            Some("https://ghcr.io/v2/acme/tool/tags/list?last=v9&n=1000".to_owned())
        );
        // Relative, Docker Hub's shape, resolved against the page asked.
        assert_eq!(
            next_link(
                r#"</v2/library/postgres/tags/list?last=17&n=1000>; rel="next""#,
                "http://127.0.0.1:9/v2/library/postgres/tags/list?n=1000"
            ),
            Some("http://127.0.0.1:9/v2/library/postgres/tags/list?last=17&n=1000".to_owned())
        );
        // Among other relations, unquoted, and in a space-separated list.
        assert_eq!(
            next_link(r#"</first>; rel="first", </two>; rel=next"#, base),
            Some("https://ghcr.io/two".to_owned())
        );
        assert_eq!(
            next_link(r#"</three>; title="a, b"; rel="prev next""#, base),
            Some("https://ghcr.io/three".to_owned())
        );
        assert_eq!(
            next_link(r#"</four>; rel=next, </last>; rel="last""#, base),
            Some("https://ghcr.io/four".to_owned())
        );
        // Absent.
        assert_eq!(next_link(r#"</first>; rel="first""#, base), None);
        assert_eq!(next_link("", base), None);
        assert_eq!(next_link("garbage", base), None);
    }
}
