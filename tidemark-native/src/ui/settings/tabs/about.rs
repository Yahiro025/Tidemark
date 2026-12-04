//! About: the version and tagline for the header block. The tab renders no
//! rows: with export, import, and the version readout gone, the centered
//! block at the top carries everything. Unknown and stored keys still
//! round-trip through the model and the settings file.

use crate::model::settings::{Settings, TIDEMARK_BUILD_VERSION};

use super::Group;

pub const VERSION_BLURB: &str = "AI agent quota on your Windows taskbar";

/// The version line under the wordmark: the stored value, or the build's.
pub fn display_version(settings: &Settings) -> String {
    if settings.app_version.is_empty() {
        TIDEMARK_BUILD_VERSION.to_string()
    } else {
        settings.app_version.clone()
    }
}

pub fn groups(_settings: &Settings) -> Vec<Group> {
    Vec::new()
}
