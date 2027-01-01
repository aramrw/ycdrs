use std::sync::Arc;

use gpui_kit::{AnyView, App, Window};
use ycdrs_ipc::PopupAnchor;

pub use ycdrs_ipc::{
    ExtensionAction, ExtensionMode, ExternalExtensionManifest, ManifestError,
    install_current_exe_manifest, install_extension_from_path, load_external_manifests,
    save_external_manifest,
};

use crate::drafts::PendingNotesDb;
use crate::popup_view::{PopupCallbacks, PopupController};
use crate::service::{LookupOutcome, SharedYomichan};
use crate::ui_config::SharedUiSettings;

/// Host services passed into in-process UI page extensions.
#[derive(Clone)]
pub struct HostContext {
    pub ycd: SharedYomichan,
    pub drafts: PendingNotesDb,
    pub ui_settings: SharedUiSettings,
    pub ipc_addr: String,
    pub open_search: Arc<dyn Fn(String, &mut Window, &mut App) + Send + Sync>,
    pub popup: PopupController,
    pub popup_callbacks: PopupCallbacks,
}

impl HostContext {
    /// Opens or updates the host's reusable floating dictionary popup.
    pub fn show_popup(
        &self,
        outcome: LookupOutcome,
        sentence: Option<String>,
        anchor: Option<PopupAnchor>,
        cx: &mut App,
    ) {
        self.popup.show_or_update(
            &self.ycd,
            &self.drafts,
            &self.ui_settings,
            &self.popup_callbacks,
            outcome,
            sentence,
            anchor,
            cx,
        );
    }

    /// Hides the host's floating dictionary popup (`force = false` respects user pinning).
    pub fn hide_popup(&self, force: bool, cx: &mut App) {
        self.popup.hide(force, cx);
    }
}

/// Trait implemented by native Rust GPUI page extensions to add a sidebar page inside `ycdrs`'s
/// [`AppShell`](crate::AppShell).
pub trait YomichanPageExtension: Send + Sync + 'static {
    /// Unique identifier for this extension tab.
    fn id(&self) -> &'static str;
    /// Display title shown in the sidebar navigation.
    fn title(&self) -> &'static str;
    /// Builds the root GPUI view for this extension page.
    fn build(&self, host: HostContext, window: &mut Window, cx: &mut App) -> AnyView;
}
