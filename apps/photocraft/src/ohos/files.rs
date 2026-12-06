//! OpenHarmony file picker, save filters, and persistent URI grants (`file-grants.json`).
//!
//! Atomic replacement needs the containing directory: a single-file grant cannot create a sibling
//! temporary file.

use craft::host::{FileError, Files, PendingPick, PickId, PickKind, PickRequest, Picked, WriteIntent};
use openharmony_ability::OpenHarmonyApp;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};
use winit::platform::ohos::{
    file_access::{self, permissions},
    plugins::files::{FileDialogFilter, FileDialogOptions, FilesExt as _},
    task,
};

// A directory read/write grant covers creating and replacing its children.
const SAVE_FOLDER_MODE: u32 = 1 | 2;

pub struct Grants {
    directory: PathBuf,
    uris: Mutex<BTreeMap<String, u32>>,
    writable: Mutex<Vec<PathBuf>>,
}

impl Grants {
    pub fn new(directory: PathBuf) -> Self {
        Self { writable: Mutex::new(vec![directory.clone()]), directory, uris: Mutex::new(BTreeMap::new()) }
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// Called on the startup worker, before recent files can be opened.
    pub fn restore(&self) {
        let saved = std::fs::read(self.directory.join("file-grants.json"));
        let saved: BTreeMap<String, u32> = match saved {
            Ok(bytes) if bytes.len() <= 1024 * 1024 => serde_json::from_slice(&bytes).unwrap_or_default(),
            _ => return,
        };
        for (uri, mode) in saved {
            if !matches!(mode, 1 | 3) {
                continue;
            }
            let policy = permissions::PolicyInfo { uri: uri.clone(), operation_mode: mode };
            match permissions::activate_permission(&[policy]) {
                Ok(failed) if failed.is_empty() => self.track(&uri, mode),
                _ => log::warn!("A saved file grant is no longer available; select the file again"),
            }
        }
    }

    fn track(&self, uri: &str, mode: u32) {
        self.uris.lock().unwrap_or_else(PoisonError::into_inner).entry(uri.to_owned()).and_modify(|old| *old |= mode).or_insert(mode);
        if mode == SAVE_FOLDER_MODE
            && let Some(path) = winit::platform::ohos::drag_drop::file_path(uri).filter(|p| p.is_dir())
        {
            let mut writable = self.writable.lock().unwrap_or_else(PoisonError::into_inner);
            if !writable.contains(&path) {
                writable.push(path);
            }
        }
    }

    pub fn persist(&self, uris: &[String], write: bool) -> Result<Vec<PathBuf>, String> {
        let paths = uris
            .iter()
            .map(|uri| winit::platform::ohos::drag_drop::file_path(uri).ok_or_else(|| "Cannot resolve selected URI".to_owned()))
            .collect::<Result<Vec<_>, _>>()?;
        // Avoid redundant file policies inside an explicitly selected writable folder.
        let individual: Vec<String> = uris.iter().zip(&paths).filter(|(_, path)| !self.can_save(path)).map(|(uri, _)| uri.clone()).collect();
        file_access::persist_paths(&individual, write)?;
        for uri in &individual {
            let mode = if write { SAVE_FOLDER_MODE } else { 1 };
            self.track(uri, mode);
        }
        let uris = self.uris.lock().unwrap_or_else(PoisonError::into_inner);
        let bytes = serde_json::to_vec(&*uris).map_err(|e| e.to_string())?;
        photocraft_format::atomic_write(&self.directory.join("file-grants.json"), &bytes).map_err(|e| e.to_string())?;
        Ok(paths)
    }

    pub fn can_save(&self, path: &Path) -> bool {
        path.parent().is_some_and(|parent| self.writable.lock().unwrap_or_else(PoisonError::into_inner).iter().any(|dir| parent.starts_with(dir)))
    }

    /// The OS picker is the user's explicit authorization for this directory.
    /// Cancellation leaves the original document and destination untouched.
    pub async fn authorize_save(&self, app: &OpenHarmonyApp, path: &Path) -> Result<bool, String> {
        if self.can_save(path) {
            return Ok(true);
        }
        let parent = path.parent().ok_or("The save path has no containing folder")?;
        let uri = winit::platform::ohos::drag_drop::file_uri(parent).ok_or("Cannot resolve the save folder URI")?;
        let response = app.show_file_dialog(FileDialogOptions::new("open-folder").default_location(uri)).await.map_err(|e| e.to_string())?;
        let Some(selected) = response.files.first() else { return Ok(false) };
        if winit::platform::ohos::drag_drop::file_path(selected).as_deref() != Some(parent) {
            return Err(format!("Select {} to save this file safely, or use Save As to choose another location", parent.display()));
        }
        self.persist(&response.files, true)?;
        Ok(true)
    }
}

#[derive(Default)]
struct Picks {
    next: u64,
    pending: BTreeMap<PickId, PickRequest>,
    answers: BTreeMap<PickId, Picked>,
    folders: BTreeMap<String, PathBuf>,
}

struct AbilityFiles {
    ability: OpenHarmonyApp,
    grants: Arc<Grants>,
    ctx: egui::Context,
    queue: task::CommandQueue,
    picks: Arc<Mutex<Picks>>,
}

pub fn file_dialog_service(ability: OpenHarmonyApp, grants: Arc<Grants>, ctx: egui::Context) -> Arc<dyn Files> {
    Arc::new(AbilityFiles { ability, grants, ctx, queue: Default::default(), picks: Default::default() })
}

async fn choose(app: &OpenHarmonyApp, grants: &Grants, request: &PickRequest) -> Result<Picked, String> {
    let kind = match request.kind {
        PickKind::Open | PickKind::OpenMany => "open-file",
        PickKind::Save => "save-file",
        PickKind::Folder => "open-folder",
    };
    let filters = request.filters.iter().map(|f| FileDialogFilter::new().name(f.name.clone()).pattern(f.extensions.join(";"))).collect();
    let mut options = FileDialogOptions::new(kind).allow_many(request.kind == PickKind::OpenMany).filters(filters);
    if let Some(dir) = request.directory.as_deref().or(request.default_directory.as_deref())
        && let Some(uri) = winit::platform::ohos::drag_drop::file_uri(dir)
    {
        options = options.default_location(uri);
    }
    if let Some(name) = &request.file_name {
        options = options.suggested_name(name.clone());
    }
    let response = app.show_file_dialog(options).await.map_err(|e| e.to_string())?;
    let Some(uri) = response.files.first() else { return Ok(Picked::Cancelled) };
    if request.kind != PickKind::Save {
        return grants.persist(&response.files, request.kind == PickKind::Folder).map(Picked::Paths);
    }
    let mut path = winit::platform::ohos::drag_drop::file_path(uri).ok_or("Cannot resolve selected save URI")?;
    let file_type = usize::try_from(response.filter).ok().filter(|&i| i < request.filters.len());
    if path.extension().is_none()
        && let Some(ext) = file_type
            .and_then(|i| request.filters.get(i)?.extensions.first().map(String::as_str))
            .or(request.suggested_extension.as_deref())
            .filter(|ext| !ext.is_empty())
    {
        path.set_extension(ext);
        if path.exists() {
            return Err(format!("Choose {} explicitly to replace the existing file", path.display()));
        }
    }
    Ok(if grants.authorize_save(app, &path).await? { Picked::Saved { path, file_type } } else { Picked::Cancelled })
}

impl AbilityFiles {
    fn enqueue(&self, mut request: PickRequest, bytes: Option<Vec<u8>>) -> PickId {
        let mut state = self.picks.lock().unwrap_or_else(PoisonError::into_inner);
        state.next = state.next.wrapping_add(1);
        let id = PickId(state.next);
        if request.directory.is_none() {
            request.directory = state.folders.get(&request.purpose).cloned();
        }
        state.pending.insert(id, request.clone());
        drop(state);
        let (app, grants, ctx, picks) = (self.ability.clone(), self.grants.clone(), self.ctx.clone(), self.picks.clone());
        self.queue.push(async move {
            if !picks.lock().unwrap_or_else(PoisonError::into_inner).pending.contains_key(&id) {
                return;
            }
            let mut answer = choose(&app, &grants, &request).await.unwrap_or_else(Picked::Unavailable);
            if let (Some(bytes), Picked::Saved { path, .. }) = (bytes, &answer) {
                if !picks.lock().unwrap_or_else(PoisonError::into_inner).pending.contains_key(&id) {
                    return;
                }
                if let Err(error) = photocraft_format::atomic_write(path, &bytes) {
                    answer = Picked::Failed(error.to_string());
                }
            }
            let mut state = picks.lock().unwrap_or_else(PoisonError::into_inner);
            if state.pending.remove(&id).is_none() {
                return;
            }
            if let Some(path) = answer.first_path() {
                let folder = if request.kind == PickKind::Folder { Some(path.as_path()) } else { path.parent() };
                if let Some(folder) = folder {
                    state.folders.insert(request.purpose, folder.to_path_buf());
                }
            }
            state.answers.insert(id, answer);
            drop(state);
            ctx.request_repaint();
        });
        id
    }
}

impl Files for AbilityFiles {
    fn pick(&self, request: PickRequest) -> PickId {
        self.enqueue(request, None)
    }
    fn save(&self, request: PickRequest, bytes: Vec<u8>) -> PickId {
        self.enqueue(request, Some(bytes))
    }
    fn take_answer(&self, id: PickId) -> Option<Picked> {
        self.picks.lock().unwrap_or_else(PoisonError::into_inner).answers.remove(&id)
    }
    fn forget(&self, id: PickId) {
        let mut state = self.picks.lock().unwrap_or_else(PoisonError::into_inner);
        state.pending.remove(&id);
        state.answers.remove(&id);
    }
    fn pending_pick(&self) -> Option<PendingPick> {
        self.picks.lock().unwrap_or_else(PoisonError::into_inner).pending.values().next().map(|request| PendingPick { request: request.clone(), sheet: false })
    }
    fn read(&self, path: &Path) -> Result<Vec<u8>, FileError> {
        std::fs::read(path).map_err(Into::into)
    }
    fn write(&self, path: &Path, bytes: &[u8], _: WriteIntent) -> Result<bool, FileError> {
        if !self.grants.can_save(path) {
            return Err(FileError::PermissionDenied(path.to_owned()));
        }
        photocraft_format::atomic_write(path, bytes).map(|()| false).map_err(|e| FileError::Other(e.to_string()))
    }
    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }
    fn last_folder(&self, purpose: &str) -> Option<PathBuf> {
        self.picks.lock().unwrap_or_else(PoisonError::into_inner).folders.get(purpose).cloned()
    }
    fn can_pick(&self) -> bool {
        true
    }
    fn browser_saves(&self) -> bool {
        false
    }
}
