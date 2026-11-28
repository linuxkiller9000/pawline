//! "Get me a llama-server" without making the user do it themselves.
//!
//! The rule this module follows: Pawline never downloads anything because it
//! decided to. Detection comes first, and when nothing is found the offer is a
//! card that names the source, the exact size, the destination and the
//! checksum, and nothing happens until the user says yes. The download is the
//! official llama.cpp release build for this machine, extracted under
//! `~/.local/share/pawline/llama/<tag>/`, so it needs no root, touches no
//! system directory, and can be removed by deleting one folder.
//!
//! The release binary is the CPU build, not the CUDA/Vulkan/ROCm/SYCL ones: it
//! carries one ggml backend per instruction set (x64, sse42, sandybridge, ...)
//! and picks at run time, which is what makes it work on a CPU with no AVX.
//!
//! All the I/O is injected (fetch, extract, check) so the decision logic here is
//! testable without a network, a tarball or a real binary.

use std::path::{Path, PathBuf};

/// The llama.cpp release Pawline installs. Pinned: a moving target would change
/// the checksum under the user's feet.
pub const TAG: &str = "b12830";

/// Everything the card and the download need about one asset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub tag: &'static str,
    pub asset: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
    pub bytes: u64,
}

/// The build Pawline offers for this machine, or None when it has none.
/// Only the CPU build for Linux x86-64 is pinned today.
pub fn candidate(os: &str, arch: &str) -> Option<Candidate> {
    if os == "linux" && (arch == "x86_64" || arch == "amd64") {
        Some(Candidate {
            tag: TAG,
            asset: "llama-b12830-bin-ubuntu-x64.tar.gz",
            url: "https://github.com/ggml-org/llama.cpp/releases/download/b12830/llama-b12830-bin-ubuntu-x64.tar.gz",
            sha256: "2d6e382b82a2bbc242444ee4f84083e6927ad78d8cd637c351b4fd94f4aab5fe",
            bytes: 23_522_743,
        })
    } else {
        None
    }
}

/// Where Pawline puts it: one folder under its own share directory, no root.
pub fn dest_dir(home: &Path, tag: &str) -> PathBuf {
    home.join(".local/share/pawline/llama").join(tag)
}

/// A llama-server Pawline installed earlier, if it is still there.
pub fn installed_at(home: &Path, tag: &str) -> Option<PathBuf> {
    let p = dest_dir(home, tag).join(format!("llama-{tag}")).join("llama-server");
    if p.is_file() {
        Some(p)
    } else {
        None
    }
}

/// Find a usable llama-server in the order that costs the user least:
/// one Pawline installed before, then one on PATH, then one sitting next to the
/// model file the user pointed at.
pub fn find_existing(
    home: &Path,
    has_on_path: &dyn Fn(&str) -> bool,
    model_file: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(p) = installed_at(home, TAG) {
        return Some(p);
    }
    if has_on_path("llama-server") {
        return Some(PathBuf::from("llama-server"));
    }
    if let Some(m) = model_file {
        if let Some(dir) = m.parent() {
            // A hand-placed copy next to the model, in any of the release layouts Pawline has pinned.
            for cand in [dir.join("llama-server"), dir.join(format!("llama-{TAG}")).join("llama-server"), dir.join("llama-b12811").join("llama-server")] {
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
    }
    None
}

/// The text of the card, exactly as the user sees it before anything happens.
pub fn card_text(c: &Candidate, home: &Path) -> String {
    let mb = c.bytes as f64 / (1024.0 * 1024.0);
    format!(
        "No llama-server was found on this computer. Pawline can install the official one.\n\
         \n\
         From: github.com/ggml-org/llama.cpp, release {}, CPU build\n\
         Size: {:.1} MB ({})\n\
         Goes to: {} (your home folder; no root, nothing system-wide)\n\
         \n\
         It is the CPU build, so it picks the right kernel at start and works on a processor without AVX. The download is checked against a fixed sha256 before anything is unpacked, and the program has to start before Pawline calls it installed. Nothing is downloaded until you say yes, and deleting that one folder removes it.",
        c.tag,
        mb,
        c.asset,
        dest_dir(home, c.tag).display()
    )
}

/// Lowercase hex sha-256 of the bytes.
pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// Does this download match the pinned checksum? A size that differs is a
/// refusal on its own: a truncated download must never be extracted.
pub fn verify(bytes: &[u8], c: &Candidate) -> Result<(), String> {
    if bytes.len() as u64 != c.bytes {
        return Err(format!(
            "the download is {} bytes, expected {} - not extracting a partial file",
            bytes.len(),
            c.bytes
        ));
    }
    let got = sha256_hex(bytes);
    if got != c.sha256 {
        return Err(format!("the download does not match its checksum (got {got})"));
    }
    Ok(())
}

/// Fetch, check, extract, and prove the binary starts. Each step is injected so
/// this is testable without a network or a real tarball.
pub fn install(
    c: &Candidate,
    home: &Path,
    fetch: impl Fn(&str) -> Result<Vec<u8>, String>,
    extract: impl Fn(&[u8], &Path) -> Result<(), String>,
    check_binary: impl Fn(&Path) -> Result<(), String>,
) -> Result<PathBuf, String> {
    let dir = dest_dir(home, c.tag);
    let bytes = fetch(c.url)?;
    verify(&bytes, c)?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
    extract(&bytes, &dir)?;
    let bin = dir.join(format!("llama-{}", c.tag)).join("llama-server");
    if !bin.is_file() {
        return Err(format!("the archive did not contain {}", bin.display()));
    }
    check_binary(&bin)?;
    Ok(bin)
}

/// The real thing: download with a progress line and a running sha-256, refuse
/// anything that does not match the pin, extract with the system `tar`, then
/// prove the binary starts before anyone is told it worked.
pub fn install_live(
    c: &Candidate,
    home: &Path,
    cancel: &std::sync::atomic::AtomicBool,
    progress: &dyn Fn(&str),
) -> Result<PathBuf, String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    use std::sync::atomic::Ordering::SeqCst;

    if let Some(p) = installed_at(home, c.tag) {
        return Ok(p);
    }
    crate::netgate::check().map_err(|e| format!("download llama-server: {e}"))?;
    let dir = dest_dir(home, c.tag);
    std::fs::create_dir_all(&dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
    let tmp = dir.join(".llama-server.tar.gz.tmp");

    let result = (|| -> Result<PathBuf, String> {
        progress(&format!("Downloading llama-server ({} MB)...", c.bytes / (1024 * 1024)));
        let mut resp = ureq::get(c.url)
            .header("User-Agent", "pawline")
            .call()
            .map_err(|e| format!("download llama-server: {e}"))?;
        let mut reader = resp.body_mut().as_reader();
        let mut file = std::io::BufWriter::new(
            std::fs::File::create(&tmp).map_err(|e| format!("create {}: {e}", tmp.display()))?,
        );
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; 256 * 1024];
        let mut done: u64 = 0;
        let mut last_mb = u64::MAX;
        loop {
            if cancel.load(SeqCst) {
                return Err("cancelled".into());
            }
            let n = reader.read(&mut buf).map_err(|e| format!("download llama-server: {e}"))?;
            if n == 0 {
                break;
            }
            done += n as u64;
            if done > c.bytes {
                return Err("the download is larger than the pinned size - not using it".into());
            }
            hasher.update(&buf[..n]);
            std::io::Write::write_all(&mut file, &buf[..n]).map_err(|e| format!("write: {e}"))?;
            let mb = done / (1024 * 1024);
            if mb != last_mb {
                last_mb = mb;
                progress(&format!("Downloading llama-server: {mb} of {} MB...", c.bytes / (1024 * 1024)));
            }
        }
        std::io::Write::flush(&mut file).map_err(|e| format!("write: {e}"))?;
        if done != c.bytes {
            return Err(format!("the download is {done} bytes, expected {} - not extracting a partial file", c.bytes));
        }
        let got: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if got != c.sha256 {
            return Err(format!("the download does not match its checksum (got {got})"));
        }
        progress("Unpacking llama-server...");
        let out = std::process::Command::new("tar")
            .arg("-xzf")
            .arg(&tmp)
            .arg("-C")
            .arg(&dir)
            .output()
            .map_err(|e| format!("could not run tar: {e}"))?;
        if !out.status.success() {
            return Err(format!("tar failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
        }
        let bin = dir.join(format!("llama-{}", c.tag)).join("llama-server");
        if !bin.is_file() {
            return Err(format!("the archive did not contain {}", bin.display()));
        }
        progress("Checking that llama-server starts...");
        check_starts(&bin)?;
        Ok(bin)
    })();

    let _ = std::fs::remove_file(&tmp);
    if result.is_err() {
        // Never leave a half-install that later looks installed.
        let _ = std::fs::remove_file(dir.join(format!("llama-{}", c.tag)).join("llama-server"));
    }
    result
}

/// Does the extracted binary actually start? A file that cannot run is not an
/// install, however good its checksum was.
pub fn check_starts(bin: &Path) -> Result<(), String> {
    let out = std::process::Command::new(bin)
        .arg("--version")
        .output()
        .map_err(|e| format!("{} did not start: {e}", bin.display()))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if out.status.success() || text.to_lowercase().contains("version") {
        Ok(())
    } else {
        Err(format!("{} started but did not report a version: {}", bin.display(), text.trim()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> PathBuf {
        PathBuf::from("/home/someone")
    }

    #[test]
    fn only_the_linux_cpu_build_is_offered_and_it_is_pinned() {
        let c = candidate("linux", "x86_64").expect("linux x86_64 has a build");
        assert_eq!(c.tag, "b12830");
        assert!(c.url.contains("llama-b12830-bin-ubuntu-x64.tar.gz"));
        assert!(c.url.starts_with("https://github.com/ggml-org/llama.cpp/releases/download/"));
        assert_eq!(c.sha256.len(), 64);
        assert!(c.bytes > 20_000_000 && c.bytes < 30_000_000);
        assert!(candidate("linux", "aarch64").is_none());
        assert!(candidate("windows", "x86_64").is_none());
        assert!(candidate("macos", "aarch64").is_none());
    }

    #[test]
    fn the_card_names_source_size_destination_and_checksum() {
        let c = candidate("linux", "x86_64").unwrap();
        let t = card_text(&c, &home());
        assert!(t.contains("github.com/ggml-org/llama.cpp"));
        assert!(t.contains("22.4 MB"), "size in the card: {t}");
        assert!(t.contains("/home/someone/.local/share/pawline/llama/b12830"));
        assert!(t.contains("checked against a fixed sha256"), "the pin is named: {t}");
        assert!(t.contains("no root"));
        assert!(t.contains("Nothing is downloaded until you say yes"));
    }

    #[test]
    fn a_wrong_checksum_or_a_short_file_is_refused() {
        let c = candidate("linux", "x86_64").unwrap();
        let short = vec![0u8; 10];
        let e = verify(&short, &c).unwrap_err();
        assert!(e.contains("partial"), "{e}");
        let mut same_size = vec![0u8; c.bytes as usize];
        same_size[0] = 7;
        let e = verify(&same_size, &c).unwrap_err();
        assert!(e.contains("checksum"), "{e}");
    }

    #[test]
    fn nothing_is_extracted_when_the_download_does_not_verify() {
        let c = candidate("linux", "x86_64").unwrap();
        let extracted = std::cell::Cell::new(false);
        let r = install(
            &c,
            &home(),
            |_| Ok(vec![1, 2, 3]),
            |_, _| {
                extracted.set(true);
                Ok(())
            },
            |_| Ok(()),
        );
        assert!(r.is_err());
        assert!(!extracted.get(), "a bad download must not reach the extractor");
    }

    #[test]
    fn a_verified_download_is_extracted_checked_and_returned() {
        let bytes: Vec<u8> = b"pretend tarball".to_vec();
        let sha: &'static str = Box::leak(sha256_hex(&bytes).into_boxed_str());
        let c = Candidate {
            tag: TAG,
            asset: "fake.tar.gz",
            url: "https://example.invalid/fake.tar.gz",
            sha256: sha,
            bytes: bytes.len() as u64,
        };
        let tmp = std::env::temp_dir().join(format!("pawline-install-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let checked = std::cell::Cell::new(false);
        let r = install(
            &c,
            &tmp,
            |_| Ok(bytes.clone()),
            |_, d| {
                let bin_dir = d.join(format!("llama-{TAG}"));
                std::fs::create_dir_all(&bin_dir).map_err(|e| e.to_string())?;
                std::fs::write(bin_dir.join("llama-server"), b"#!/bin/sh\n").map_err(|e| e.to_string())
            },
            |bin| {
                checked.set(true);
                assert!(bin.is_file(), "the check runs on the extracted binary");
                Ok(())
            },
        )
        .expect("verified bytes install");
        assert!(checked.get());
        assert_eq!(r, dest_dir(&tmp, TAG).join(format!("llama-{TAG}")).join("llama-server"));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn an_existing_install_is_found_before_anything_else() {
        let tmp = std::env::temp_dir().join(format!("pawline-find-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let bin = dest_dir(&tmp, TAG).join(format!("llama-{TAG}")).join("llama-server");
        std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
        std::fs::write(&bin, b"#!/bin/sh\n").unwrap();
        let found = find_existing(&tmp, &|_| true, None).unwrap();
        assert_eq!(found, bin);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn path_then_next_to_the_model_are_the_next_places() {
        let empty = std::env::temp_dir().join("pawline-no-install-here");
        let on_path = find_existing(&empty, &|_| true, None).unwrap();
        assert_eq!(on_path, PathBuf::from("llama-server"));
        let none = find_existing(&empty, &|_| false, None);
        assert!(none.is_none());

        let dir = std::env::temp_dir().join(format!("pawline-model-dir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let model = dir.join("smolvlm.gguf");
        std::fs::write(&model, b"x").unwrap();
        let beside = dir.join("llama-server");
        std::fs::write(&beside, b"#!/bin/sh\n").unwrap();
        let found = find_existing(&empty, &|_| false, Some(&model)).unwrap();
        assert_eq!(found, beside);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
