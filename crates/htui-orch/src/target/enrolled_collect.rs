//! MOD-47 M3 T5a (D3): the collecting half of an enrolled run's branch return.
//!
//! The worker staged the run branch as a bundle through the store ([`TargetOps::stage_collect`]);
//! [`collect_uploaded`] downloads it into a `0600` quarantine file on this box, checks its length
//! and sha256 against what the worker announced, and hands the file to [`collect_file`]: the same
//! verify, quarantined `index-pack --strict`, connectivity, consent and compare-and-swap as a
//! bundle made through a channel. The rows go only once the branch moved or there was nothing to
//! move; a refusal or a question to the person keeps them, so the person can answer and retry.
//!
//! [`TargetOps::stage_collect`]: super::ops::TargetOps::stage_collect

use std::path::Path;

use htui_core::model::{ENROLLED_BUNDLE_CAP, RepoId, RunId};
use htui_core::prompt::digest::sha256_hex_file;
use htui_core::store::{CollectBundleAccess, StoreError};
use tokio::io::AsyncWriteExt as _;

use crate::isolate::IsolateError;
use crate::isolate::git::{Cli, blocking};
use crate::target::collect::{
    CollectOutcome, CollectRefusal, CollectRequest, collect_file, scratch_not_absolute,
};
use crate::target::ops::CollectRepo;
use crate::target::util::Quarantine;

/// Collects the bundle the enrolled worker uploaded for \`req.run\` and \`req.repo\` into
/// \`req.local_branch\` of \`checkout\`, this box's checkout of \`req.repo\`.
///
/// \`scratch\` is an absolute directory on this box; the download and the object quarantine are
/// made in it and removed on every exit, a dropped future included. The bundle may hold at most
/// \`min(cap, ENROLLED_BUNDLE_CAP)\` bytes.
///
/// # Errors
/// [`CollectRefusal::NoBundle`] when the store holds no finished upload,
/// [`CollectRefusal::BundleTooLarge`] over the cap, [`CollectRefusal::BundleCorrupt`] when what
/// the store returns is not the bundle it announced, [`CollectRefusal::Git`] for the store's own
/// failure or a bad request, and [`collect_file`]'s refusals.
pub async fn collect_uploaded(
    access: &dyn CollectBundleAccess,
    cli: &Cli,
    req: &CollectRepo,
    checkout: &Path,
    scratch: &Path,
    cap: u64,
) -> Result<CollectOutcome, CollectRefusal> {
    if scratch.is_relative() {
        return Err(IsolateError::Refused(scratch_not_absolute(scratch)).into());
    }
    let meta = match access.meta(req.run, req.repo).await.map_err(store_failed)? {
        Some(meta) if meta.complete => meta,
        _ => return Err(CollectRefusal::NoBundle { repo: req.repo }),
    };
    if meta.size == 0 {
        // The marker: the run branch never left the base. Nothing to download.
        drop_rows(access, req.run, req.repo).await;
        return Ok(CollectOutcome::Nothing);
    }
    let cap = cap.min(ENROLLED_BUNDLE_CAP);
    if meta.size > cap {
        return Err(CollectRefusal::BundleTooLarge {
            size: meta.size,
            cap,
        });
    }

    let download =
        Quarantine::file(scratch.join(format!("collect-{}.bundle", uuid::Uuid::now_v7())));
    download_into(access, req, &meta, download.path()).await?;

    let request = CollectRequest {
        repo: checkout.to_path_buf(),
        target_dir: req.target_dir.clone(),
        run_branch: req.run_branch.clone(),
        base: req.base.clone(),
        local_branch: req.local_branch.clone(),
        extra_confirm_paths: req.extra_confirm_paths.clone(),
        scratch: scratch.to_path_buf(),
        cap,
        consent: req.consent.clone(),
    };
    let outcome = collect_file(cli, &request, download.path(), &meta.tip).await?;
    if !matches!(outcome, CollectOutcome::NeedsConsent { .. }) {
        drop_rows(access, req.run, req.repo).await;
    }
    Ok(outcome)
}

fn store_failed(err: StoreError) -> CollectRefusal {
    IsolateError::Git(format!("the collect bundle store: {err}")).into()
}

fn corrupt(why: impl Into<String>) -> CollectRefusal {
    CollectRefusal::BundleCorrupt { why: why.into() }
}

/// Deletes the pair's rows; a failure is logged, not a refusal: the branch has moved.
async fn drop_rows(access: &dyn CollectBundleAccess, run: RunId, repo: RepoId) {
    if let Err(err) = access.drop_bundle(run, repo).await {
        tracing::warn!(%run, %repo, %err, "a collected bundle's rows could not be dropped");
    }
}

/// Writes the chunks of the complete bundle \`meta\` describes into the new file \`path\` and
/// checks the length and the digest.
async fn download_into(
    access: &dyn CollectBundleAccess,
    req: &CollectRepo,
    meta: &htui_core::model::CollectBundleMeta,
    path: &Path,
) -> Result<(), CollectRefusal> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = tokio::fs::File::from_std(options.open(path).map_err(IsolateError::from)?);

    let mut received = 0_u64;
    for seq in 0..meta.chunks {
        let chunk = access
            .read_chunk(req.run, req.repo, seq)
            .await
            .map_err(store_failed)?
            .ok_or_else(|| corrupt(format!("chunk {seq} is missing")))?;
        received += chunk.len() as u64;
        if received > meta.size {
            return Err(corrupt(format!(
                "it holds more than the {} bytes announced",
                meta.size
            )));
        }
        file.write_all(&chunk).await.map_err(IsolateError::from)?;
    }
    file.flush().await.map_err(IsolateError::from)?;
    drop(file);
    if received != meta.size {
        return Err(corrupt(format!(
            "it holds {received} bytes of the {} announced",
            meta.size
        )));
    }
    let owned = path.to_path_buf();
    let digest = blocking(move || sha256_hex_file(&owned).map_err(IsolateError::from)).await?;
    if digest != meta.sha256 {
        return Err(corrupt("its sha256 is not the one announced"));
    }
    Ok(())
}
