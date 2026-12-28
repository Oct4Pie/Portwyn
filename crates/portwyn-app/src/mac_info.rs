//! The Mac a problem report came from: model, chip, macOS and memory. No
//! serial numbers or names.
use serde::Serialize;
use std::process::Command;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct MacInfo {
    /// Apple's model identifier, e.g. `Mac14,2`.
    pub model: Option<String>,
    pub chip: Option<String>,
    pub macos: Option<String>,
    pub memory_gb: Option<u64>,
}

fn sysctl(name: &str) -> Option<String> {
    let output = Command::new("/usr/sbin/sysctl")
        .args(["-n", name])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (output.status.success() && !text.is_empty() && text.len() <= 64).then_some(text)
}

impl MacInfo {
    #[must_use]
    pub fn current() -> Self {
        Self {
            model: sysctl("hw.model"),
            chip: sysctl("machdep.cpu.brand_string"),
            macos: sysctl("kern.osproductversion"),
            memory_gb: sysctl("hw.memsize")
                .and_then(|bytes| bytes.parse::<u64>().ok())
                .map(|bytes| bytes / (1024 * 1024 * 1024)),
        }
    }

    /// One line for the report review, e.g. `Mac14,2 · Apple M2 · 16 GB · macOS 26.1`.
    #[must_use]
    pub fn line(&self) -> String {
        [
            self.model.clone(),
            self.chip.clone(),
            self.memory_gb.map(|gb| format!("{gb} GB")),
            self.macos
                .as_ref()
                .map(|version| format!("macOS {version}")),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_skips_unknown_fields() {
        let info = MacInfo {
            model: Some("Mac14,2".into()),
            chip: Some("Apple M2".into()),
            macos: Some("26.1".into()),
            memory_gb: Some(16),
        };
        assert_eq!(info.line(), "Mac14,2 · Apple M2 · 16 GB · macOS 26.1");
        assert_eq!(MacInfo::default().line(), "");
    }
}
