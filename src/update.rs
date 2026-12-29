//! Manual checks query the public release metadata only. A download always
//! requires a separate click and uses the project's fixed GitHub page.
use eframe::egui;
use semver::Version;
use std::{cmp::Ordering, sync::mpsc, time::Duration};

pub const RELEASES: &str = "https://github.com/fc235/Rtools/releases/latest";
const API: &str = "https://api.github.com/repos/fc235/Rtools/releases/latest";
const INVALID: &str = "无法识别发布版本";
type Reply = Result<Version, &'static str>;

#[derive(serde::Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
}

impl Release {
    fn version(self) -> Reply {
        if self.draft || self.prerelease {
            return Err("未找到正式版");
        }
        let tag = self
            .tag_name
            .strip_prefix(['v', 'V'])
            .unwrap_or(&self.tag_name);
        let version = Version::parse(tag).map_err(|_| INVALID)?;
        if !version.pre.is_empty() {
            return Err("未找到正式版");
        }
        Ok(version)
    }
}

fn fetch() -> Reply {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .user_agent("rtools")
        .https_only(true)
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .into();
    let mut response = agent
        .get(API)
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|err| match err {
            ureq::Error::StatusCode(403 | 429) => "访问受限，请稍后重试",
            ureq::Error::StatusCode(404) => "未找到正式版",
            ureq::Error::Timeout(_) => "检查超时，请重试",
            _ => "无法连接 GitHub",
        })?;
    response
        .body_mut()
        .with_config()
        .limit(256 * 1024)
        .read_json::<Release>()
        .map_err(|_| INVALID)?
        .version()
}

#[derive(Default)]
pub enum Check {
    #[default]
    Idle,
    Checking(mpsc::Receiver<Reply>),
    Current,
    Ahead(Version),
    Available(Version),
    Failed(&'static str),
}

impl Check {
    pub fn start(&mut self, ctx: &egui::Context) {
        if matches!(self, Self::Checking(_)) {
            return;
        }
        let (tx, rx) = mpsc::channel();
        *self = Self::Checking(rx);
        let ctx = ctx.clone();
        ctx.request_repaint();
        std::thread::spawn(move || {
            if tx.send(fetch()).is_ok() {
                ctx.request_repaint();
            }
        });
    }

    pub fn poll(&mut self) {
        let Self::Checking(rx) = self else { return };
        *self = match rx.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Self::Failed("检查中断，请重试"),
            Ok(Err(message)) => Self::Failed(message),
            Ok(Ok(latest)) => Self::compare(env!("CARGO_PKG_VERSION"), latest),
        };
    }

    fn compare(installed: &str, latest: Version) -> Self {
        let current = Version::parse(installed).expect("Cargo requires a valid version");
        match latest.cmp_precedence(&current) {
            Ordering::Greater => Self::Available(latest),
            Ordering::Equal => Self::Current,
            Ordering::Less => Self::Ahead(latest),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_stable_github_tags_are_accepted() {
        let release = |tag: &str, draft, prerelease| {
            Release {
                tag_name: tag.to_owned(),
                draft,
                prerelease,
            }
            .version()
        };
        for tag in ["v1.2.3", "1.2.3", "V1.2.3"] {
            assert_eq!(release(tag, false, false), Ok(Version::new(1, 2, 3)));
        }
        for tag in ["", "v1.2", "v1.2.3-rc.1", "v0.01.0", "v1.2.3/path"] {
            assert!(release(tag, false, false).is_err());
        }
        assert!(release("v2.0.0", true, false).is_err());
        assert!(release("v2.0.0", false, true).is_err());
        assert!(serde_json::from_str::<Release>(r#"{"tag_name":"v1.0.0"}"#).is_err());
    }

    #[test]
    fn numeric_precedence_ignores_build_metadata_and_never_downgrades() {
        let compare = |local, tag| Check::compare(local, Version::parse(tag).unwrap());
        assert!(matches!(compare("0.9.9", "0.10.0"), Check::Available(_)));
        assert!(matches!(
            compare("1.0.0-rc.1", "1.0.0"),
            Check::Available(_)
        ));
        assert!(matches!(compare("1.0.0", "1.0.0+build"), Check::Current));
        assert!(matches!(compare("2.0.0", "1.99.99"), Check::Ahead(_)));
    }
}
