mod detail;
mod form;
mod rich;
mod settings;

use detail::Pane;
use form::{Answer, Field, Input};
use jiralight::Client;
use serde_json::{json, Map, Value};
use settings::{Settings, SprintFilters};
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::{
    GetStockObject, InvalidateRect, COLOR_BTNFACE, DEFAULT_GUI_FONT,
};
use windows_sys::Win32::Graphics::GdiPlus::{
    GdiplusShutdown, GdiplusStartup, GdiplusStartupInput, Ok as GDI_OK,
};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus, VK_ESCAPE};
use windows_sys::Win32::UI::Shell::{
    FOLDERID_Downloads, SHGetKnownFolderPath, ShellExecuteW, KF_FLAG_DONT_VERIFY,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const RESPONSE: u32 = WM_APP + 1;
const SELECT: u32 = WM_APP + 2;
const START: u32 = WM_APP + 3;
/// Posted by the detail pane when someone chooses Reply. WPARAM is the comment index.
const REPLY: u32 = WM_APP + 4;
/// Posted by the detail pane when someone clicks an inline image. WPARAM is its line index.
const OPEN_IMAGE: u32 = WM_APP + 5;
/// Posted by the detail pane when someone chooses Edit on the Changelog row.
const EDIT_CHANGELOG: u32 = WM_APP + 6;
const LAYOUT: u32 = WM_APP + 7;
const TODAY_TIMER: usize = 1;
const SPRINT: u16 = 101;
const ASSIGNEE: u16 = 102;
const REFRESH: u16 = 103;
const SETTINGS: u16 = 104;
const STATUS: u16 = 105;
const POINTS: u16 = 106;
const WORK: u16 = 107;
const LIVE: u16 = 108;
const DOWNLOAD: u16 = 109;
const DOWNLOAD_ALL: u16 = 111;
const CLOSE_DETAILS: u16 = 112;
const COMMENT: u16 = 113;
const COLUMNS: [&str; 5] = ["key", "summary", "status", "assignee", "points"];

pub fn run() {
    unsafe {
        SetProcessDPIAware();
        let startup = GdiplusStartupInput {
            GdiplusVersion: 1,
            ..zeroed()
        };
        let mut graphics = 0;
        if GdiplusStartup(&mut graphics, &startup, null_mut()) != GDI_OK {
            show_message(null_mut(), "Could not start Windows graphics.");
            return;
        }
        let controls = INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_LISTVIEW_CLASSES,
        };
        InitCommonControlsEx(&controls);
        let class_name = wide("JiraLight");
        let class = WNDCLASSW {
            lpszClassName: class_name.as_ptr(),
            hInstance: instance(),
            lpfnWndProc: Some(window_proc),
            // build.rs embeds icon/JiraLight.ico as icon group 1.
            hIcon: LoadIconW(instance(), 1 as windows_sys::core::PCWSTR),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: (COLOR_BTNFACE as usize + 1) as _,
            ..zeroed()
        };
        RegisterClassW(&class);
        let (sender, receiver) = mpsc::channel();
        let state = Box::new(RefCell::new(App::new(sender, receiver)));
        let window = CreateWindowExW(
            0,
            class_name.as_ptr(),
            class_name.as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1180,
            770,
            null_mut(),
            null_mut(),
            instance(),
            (&*state as *const RefCell<App>).cast(),
        );
        if !window.is_null() {
            ShowWindow(window, SW_SHOW);
            PostMessageW(window, START, 0, 0);
            let mut message: MSG = zeroed();
            while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
                if message.message == WM_KEYDOWN
                    && message.wParam == VK_ESCAPE as WPARAM
                    && {
                        let app = state.borrow();
                        [app.controls.list, app.controls.detail].contains(&message.hwnd)
                    }
                {
                    SendMessageW(window, WM_COMMAND, CLOSE_DETAILS as WPARAM, 0);
                } else if IsDialogMessageW(window, &message) == 0 {
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
        }
        drop(state);
        GdiplusShutdown(graphics);
    }
}

struct Job {
    client: Arc<Client>,
    generation: u64,
    active_selection: Arc<AtomicU64>,
    request: &'static str,
    args: Value,
    tag: Tag,
}
enum Tag {
    Sprints(Option<u64>),
    Issues(u64),
    Detail(u64),
    Media(u64, Vec<String>),
    Preview(u64, String),
    Workflow(u64),
    Today(u64),
    Edit {
        message: &'static str,
        refresh: bool,
        operation: &'static str,
    },
    Download(String),
    DownloadAll(String),
    Comment(String),
    OpenFile(String),
    People,
    Changelog(String),
    Prefetch,
}
struct Completion {
    generation: u64,
    tag: Tag,
    result: Result<Value, String>,
}

fn worker(window: HWND, responses: mpsc::Sender<Completion>) -> mpsc::Sender<Job> {
    let (sender, receiver) = mpsc::channel::<Job>();
    let window = window as usize;
    std::thread::spawn(move || {
        while let Ok(job) = receiver.recv() {
            let obsolete = match &job.tag {
                Tag::Detail(ticket) | Tag::Preview(ticket, _) | Tag::Media(ticket, _) => {
                    job.active_selection.load(Ordering::Relaxed) != *ticket
                }
                _ => false,
            };
            if obsolete {
                continue;
            }
            let result = job.client.call(job.request, &job.args);
            if responses
                .send(Completion {
                    generation: job.generation,
                    tag: job.tag,
                    result,
                })
                .is_err()
            {
                break;
            }
            unsafe {
                PostMessageW(window as HWND, RESPONSE, 0, 0);
            }
        }
    });
    sender
}

#[derive(Default)]
struct Controls {
    list: HWND,
    detail: HWND,
    sprint: HWND,
    assignee: HWND,
    refresh: HWND,
    settings: HWND,
    status: HWND,
    points: HWND,
    work: HWND,
    live: HWND,
    attachments: HWND,
    download: HWND,
    download_all: HWND,
    close_details: HWND,
    comment: HWND,
    notice: HWND,
    today: HWND,
}

struct App {
    window: HWND,
    controls: Controls,
    pane: Box<RefCell<Pane>>,
    send_response: mpsc::Sender<Completion>,
    responses: mpsc::Receiver<Completion>,
    worker: Option<mpsc::Sender<Job>>,
    assets: Option<mpsc::Sender<Job>>,
    downloads: Option<mpsc::Sender<Job>>,
    media: Option<mpsc::Sender<Job>>,
    workflow_worker: Option<mpsc::Sender<Job>>,
    worklog_worker: Option<mpsc::Sender<Job>>,
    people_worker: Option<mpsc::Sender<Job>>,
    prefetch_worker: Option<mpsc::Sender<Job>>,
    /// Names offered for mentions. Loaded once per connection.
    people: Vec<String>,
    settings: Settings,
    view_filters: SprintFilters,
    client: Option<Arc<Client>>,
    generation: u64,
    workflow_ticket: u64,
    workflow_pending: VecDeque<Value>,
    pending_state: Option<String>,
    today_ticket: u64,
    detail_ticket: Arc<AtomicU64>,
    sprints: Vec<Value>,
    issues: Vec<Value>,
    visible: Vec<usize>,
    assignees: Vec<Option<String>>,
    attachments: Vec<Value>,
    comments: Vec<Value>,
    /// The shown issue's Changelog as plain text, or None when it is unknown or the board has none.
    changelog: Option<String>,
    changelog_formatted: bool,
    /// Attachment IDs for inline images that Jira identified by media ID.
    image_attachments: HashMap<String, String>,
    loaded_sprint: Option<u64>,
    selected: Option<String>,
    can_edit_points: bool,
    editing: bool,
    loading: bool,
    downloading: bool,
}

impl App {
    fn new(send_response: mpsc::Sender<Completion>, responses: mpsc::Receiver<Completion>) -> Self {
        Self {
            window: null_mut(),
            controls: Controls::default(),
            pane: Box::new(Pane::new()),
            send_response,
            responses,
            worker: None,
            assets: None,
            downloads: None,
            media: None,
            workflow_worker: None,
            worklog_worker: None,
            people_worker: None,
            prefetch_worker: None,
            people: Vec::new(),
            settings: Settings::load(),
            view_filters: SprintFilters::default(),
            client: None,
            generation: 0,
            workflow_ticket: 0,
            workflow_pending: VecDeque::new(),
            pending_state: None,
            today_ticket: 0,
            detail_ticket: Arc::new(AtomicU64::new(0)),
            sprints: Vec::new(),
            issues: Vec::new(),
            visible: Vec::new(),
            assignees: Vec::new(),
            attachments: Vec::new(),
            comments: Vec::new(),
            changelog: None,
            changelog_formatted: false,
            image_attachments: HashMap::new(),
            loaded_sprint: None,
            selected: None,
            can_edit_points: false,
            editing: false,
            loading: false,
            downloading: false,
        }
    }

    unsafe fn create(&mut self, window: HWND) {
        self.window = window;
        let combo = WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32;
        self.controls.sprint = control(window, "COMBOBOX", "", combo, SPRINT);
        self.controls.assignee = control(window, "COMBOBOX", "", combo, ASSIGNEE);
        self.controls.refresh = control(window, "BUTTON", "Refresh", WS_TABSTOP, REFRESH);
        self.controls.settings = control(window, "BUTTON", "Settings…", WS_TABSTOP, SETTINGS);
        self.controls.status = control(window, "BUTTON", "Change State…", WS_TABSTOP, STATUS);
        self.controls.points = control(window, "BUTTON", "Story Points…", WS_TABSTOP, POINTS);
        self.controls.work = control(window, "BUTTON", "Log Work…", WS_TABSTOP, WORK);
        self.controls.live = control(window, "BUTTON", "Open in Jira", WS_TABSTOP, LIVE);
        self.controls.attachments = control(window, "COMBOBOX", "", combo, 110);
        self.controls.download = control(window, "BUTTON", "Download…", WS_TABSTOP, DOWNLOAD);
        self.controls.notice = control(window, "STATIC", "", 0, 0);
        self.controls.today = control(window, "STATIC", "Today · —", 0, 0);

        let list = CreateWindowExW(
            WS_EX_CLIENTEDGE,
            WC_LISTVIEWW,
            null(),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | LVS_REPORT
                | LVS_OWNERDATA
                | LVS_SINGLESEL
                | LVS_SHOWSELALWAYS,
            0,
            0,
            0,
            0,
            window,
            null_mut(),
            instance(),
            null(),
        );
        SendMessageW(
            list,
            WM_SETFONT,
            GetStockObject(DEFAULT_GUI_FONT) as WPARAM,
            1,
        );
        SendMessageW(
            list,
            LVM_SETEXTENDEDLISTVIEWSTYLE,
            0,
            (LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER) as LPARAM,
        );
        for (index, (label, width)) in [
            ("Issue", 94),
            ("Summary", 235),
            ("State", 94),
            ("Assignee", 112),
            ("Points", 57),
        ]
        .iter()
        .enumerate()
        {
            let mut text = wide(label);
            let column = LVCOLUMNW {
                mask: LVCF_TEXT | LVCF_WIDTH | LVCF_SUBITEM,
                cx: *width,
                pszText: text.as_mut_ptr(),
                iSubItem: index as i32,
                ..zeroed()
            };
            SendMessageW(
                list,
                LVM_INSERTCOLUMNW,
                index,
                (&column as *const LVCOLUMNW) as LPARAM,
            );
        }
        self.controls.list = list;
        self.controls.download_all =
            control(window, "BUTTON", "Download All", WS_TABSTOP, DOWNLOAD_ALL);
        self.controls.close_details =
            control(window, "BUTTON", "Close Details", WS_TABSTOP, CLOSE_DETAILS);
        self.controls.comment = control(window, "BUTTON", "Add Comment…", WS_TABSTOP, COMMENT);
        self.controls.detail = Pane::create(window, &self.pane);
        self.set_attachments(Vec::new());
        set_combo(self.controls.sprint, ["No sprint selected"].into_iter());
        self.populate_assignees();
        self.reset_detail("Select an issue to see its details.");
        self.update_actions();
    }

    unsafe fn layout(&self) {
        let c = &self.controls;
        let mut rect: RECT = zeroed();
        GetClientRect(self.window, &mut rect);
        let details_open = self.selected.is_some();
        let left = if details_open {
            (rect.right / 2 - 12).max(0)
        } else {
            rect.right
        };
        let right = (rect.right - left - 12).max(0);
        let height = rect.bottom;
        // Leave enough room for the filters and their labels at the top of
        // the issue list. These widths include native button padding.
        let picker_width = (left - 202).clamp(80, 326);
        let sprint_width = picker_width * 3 / 5;
        let assignee_width = picker_width - sprint_width;
        for (handle, x, y, width, control_height) in [
            (c.sprint, 12, 12, sprint_width, 212),
            (c.assignee, 20 + sprint_width, 12, assignee_width, 212),
            (c.refresh, 28 + picker_width, 12, 72, 26),
            (c.settings, 108 + picker_width, 12, 82, 26),
            (c.status, 12, 46, 128, 26),
            (c.points, 148, 46, 120, 26),
            (c.work, 276, 46, 104, 26),
        ] {
            MoveWindow(handle, x, y, width, control_height, 1);
        }
        MoveWindow(
            c.list,
            12,
            82,
            (left - 24).max(40),
            (height - 113).max(40),
            1,
        );
        SendMessageW(
            c.list,
            LVM_SETCOLUMNWIDTH,
            1,
            (left - 410).max(124) as LPARAM,
        );
        // Resizing can paint the owner-data list while App is still borrowed,
        // so Win32 cannot retrieve the cell text until the next paint.
        InvalidateRect(c.list, null(), 1);
        if details_open {
            let picker = (right - 218).max(50);
            MoveWindow(c.comment, left + right - 372, 12, 128, 26, 1);
            MoveWindow(c.live, left + right - 234, 12, 112, 26, 1);
            MoveWindow(c.close_details, left + right - 112, 12, 112, 26, 1);
            MoveWindow(c.attachments, left, 46, picker, 212, 1);
            MoveWindow(c.download, left + picker + 6, 46, 98, 26, 1);
            MoveWindow(c.download_all, left + picker + 110, 46, 108, 26, 1);
            MoveWindow(c.detail, left, 80, right, (height - 111).max(40), 1);
        }
        let visibility = if details_open { SW_SHOWNA } else { SW_HIDE };
        for control in [
            c.detail,
            c.live,
            c.close_details,
            c.comment,
            c.attachments,
            c.download,
            c.download_all,
        ] {
            ShowWindow(control, visibility);
        }
        MoveWindow(
            c.notice,
            12,
            (height - 24).max(0),
            (rect.right - 204).max(40),
            19,
            1,
        );
        MoveWindow(
            c.today,
            (rect.right - 180).max(12),
            (height - 24).max(0),
            168,
            19,
            1,
        );
    }

    fn start(&mut self) {
        self.worker = Some(worker(self.window, self.send_response.clone()));
        self.assets = Some(worker(self.window, self.send_response.clone()));
        self.downloads = Some(worker(self.window, self.send_response.clone()));
        self.media = Some(worker(self.window, self.send_response.clone()));
        self.workflow_worker = Some(worker(self.window, self.send_response.clone()));
        self.worklog_worker = Some(worker(self.window, self.send_response.clone()));
        self.people_worker = Some(worker(self.window, self.send_response.clone()));
        self.prefetch_worker = Some(worker(self.window, self.send_response.clone()));
        if let Some(client) = self
            .settings
            .token()
            .and_then(|token| self.settings.client(&token).ok())
        {
            self.connect(client);
        } else {
            self.configure();
        }
    }

    fn connect(&mut self, client: Client) {
        self.client = Some(Arc::new(client));
        self.generation = self.generation.wrapping_add(1);
        self.loaded_sprint = None;
        self.pending_state = None;
        self.workflow_pending.clear();
        self.workflow_ticket = self.workflow_ticket.wrapping_add(1);
        self.set_today("Today · —");
        self.view_filters = self.settings.filters();
        self.sprints.clear();
        self.issues.clear();
        self.editing = false;
        self.loading = false;
        self.downloading = false;
        self.selected = None;
        self.can_edit_points = false;
        self.populate_assignees();
        self.filter();
        self.load_sprints();
        self.people.clear();
        self.request("users", Value::Null, Tag::People);
    }

    fn configure(&mut self) {
        let settings = &self.settings;
        let fields = [
            Field("Jira Cloud URL".into(), Input::Text(settings.site.clone())),
            Field("Email".into(), Input::Text(settings.email.clone())),
            Field(
                "API token".into(),
                Input::Secret(settings.token().unwrap_or_default()),
            ),
            Field("Board ID".into(), Input::Text(settings.board.clone())),
            Field(
                "Cloud ID (scoped tokens)".into(),
                Input::Text(settings.cloud_id.clone()),
            ),
        ];
        let Some(answers) = form::show(self.window, "Jira Connection", "Connect", &fields) else {
            return;
        };
        let mut answers = answers.into_iter().map(|answer| match answer {
            Answer::Text(value) => value.trim().to_owned(),
            _ => String::new(),
        });
        let Some(site) = answers.next() else { return };
        let Some(email) = answers.next() else { return };
        let Some(token) = answers.next() else { return };
        let Some(board) = answers.next() else { return };
        let Some(cloud_id) = answers.next() else {
            return;
        };
        let settings = Settings {
            site,
            email,
            board,
            cloud_id,
        };
        match settings.client(&token).and_then(|client| {
            settings.save(&token)?;
            Ok(client)
        }) {
            Ok(client) => {
                self.settings = settings;
                self.connect(client);
            }
            Err(error) => self.error(&error),
        }
    }

    fn request(&self, request: &'static str, args: Value, tag: Tag) {
        let queue = match tag {
            Tag::Preview(_, _) => &self.assets,
            Tag::Download(_) | Tag::DownloadAll(_) | Tag::OpenFile(_) => &self.downloads,
            Tag::Media(_, _) => &self.media,
            Tag::Workflow(_) => &self.workflow_worker,
            Tag::Today(_) => &self.worklog_worker,
            Tag::People => &self.people_worker,
            Tag::Prefetch => &self.prefetch_worker,
            _ => &self.worker,
        };
        if let (Some(client), Some(queue)) = (&self.client, queue) {
            let _ = queue.send(Job {
                client: Arc::clone(client),
                generation: self.generation,
                active_selection: self.detail_ticket.clone(),
                request,
                args,
                tag,
            });
        }
    }

    fn refresh(&mut self) {
        let Some(client) = &self.client else { return };
        if self.editing || self.loading {
            return;
        }
        self.detail_ticket.fetch_add(1, Ordering::Relaxed);
        let _ = client.call("clear_cache", &Value::Null);
        self.load_sprints();
    }

    fn load_sprints(&mut self) {
        self.refresh_today(false);
        self.loading = true;
        self.update_actions();
        self.notice("Loading sprints…");
        let wanted = self.loaded_sprint.or(self.view_filters.sprint);
        self.request("sprints", json!({"selected": wanted}), Tag::Sprints(wanted));
    }

    fn select_sprint(&mut self, remember: bool) {
        let sprint = selected_index(self.controls.sprint)
            .and_then(|index| self.sprints.get(index))
            .and_then(|item| item["id"].as_u64());
        let saved = remember && sprint.is_some();
        if saved {
            self.view_filters.sprint = sprint;
        }
        if self.loaded_sprint != sprint {
            self.pending_state = None;
            self.workflow_pending.clear();
            self.workflow_ticket = self.workflow_ticket.wrapping_add(1);
            self.issues.clear();
            self.selected = None;
            self.populate_assignees();
            self.filter();
        }
        self.loaded_sprint = sprint;
        if let Some(id) = sprint {
            self.load_issues(id);
        } else {
            self.notice("No active or upcoming sprints.");
            self.update_actions();
        }
        if saved {
            self.save_filters();
        }
    }

    fn load_issues(&mut self, id: u64) {
        self.loading = true;
        self.update_actions();
        self.notice("Loading issues…");
        self.prefetch_details(id);
        self.request("issues", json!({"sprint": id}), Tag::Issues(id));
    }

    fn populate_assignees(&mut self) {
        let old = self.view_filters.assignee.as_ref();
        let mut entries: Vec<(String, String)> = self
            .issues
            .iter()
            .map(|issue| {
                (
                    value_str(&issue["assignee_id"]).into(),
                    issue["assignee"].as_str().unwrap_or("Unassigned").into(),
                )
            })
            .collect();
        if let Some(id) = old.filter(|id| !entries.iter().any(|entry| &entry.0 == *id)) {
            let name = self.view_filters.assignee_name.clone().unwrap_or_else(|| {
                if id.is_empty() {
                    "Unassigned".into()
                } else {
                    "Saved assignee".into()
                }
            });
            entries.push((id.clone(), name));
        }
        entries.sort_by(|a, b| {
            a.1.to_lowercase()
                .cmp(&b.1.to_lowercase())
                .then(a.0.cmp(&b.0))
        });
        entries.dedup_by(|a, b| a.0 == b.0);
        set_combo(
            self.controls.assignee,
            std::iter::once("All Assignees").chain(entries.iter().map(|entry| entry.1.as_str())),
        );
        self.assignees = std::iter::once(None)
            .chain(entries.into_iter().map(|entry| Some(entry.0)))
            .collect();
        if let Some(index) = self.assignees.iter().position(|id| id.as_ref() == old) {
            choose(self.controls.assignee, index);
        }
    }

    fn select_assignee(&mut self) {
        if let Some(id) =
            selected_index(self.controls.assignee).and_then(|index| self.assignees.get(index))
        {
            self.view_filters.assignee = id.clone();
            self.view_filters.assignee_name = id.as_ref().map(|id| {
                if id.is_empty() {
                    return "Unassigned".into();
                }
                self.issues
                    .iter()
                    .find(|issue| value_str(&issue["assignee_id"]) == id)
                    .and_then(|issue| issue["assignee"].as_str())
                    .map(str::to_owned)
                    .or_else(|| self.view_filters.assignee_name.clone())
                    .unwrap_or_else(|| "Saved assignee".into())
            });
        }
        self.filter();
        self.save_filters();
    }

    fn save_filters(&self) {
        if let Err(error) = self.settings.save_filters(&self.view_filters) {
            self.notice(&error);
        }
    }

    fn filter(&mut self) {
        let filter = selected_index(self.controls.assignee)
            .and_then(|i| self.assignees.get(i))
            .and_then(Option::as_deref);
        self.visible = self
            .issues
            .iter()
            .enumerate()
            .filter(|(_, item)| filter.is_none_or(|id| value_str(&item["assignee_id"]) == id))
            .map(|(index, _)| index)
            .collect();
        let selected = self.selected.as_ref().and_then(|key| {
            self.visible
                .iter()
                .position(|&i| self.issues[i]["key"].as_str() == Some(key))
        });
        unsafe {
            let list = self.controls.list;
            SendMessageW(list, LVM_SETITEMCOUNT, self.visible.len(), 0);
            let clear = LVITEMW {
                stateMask: LVIS_SELECTED | LVIS_FOCUSED,
                ..zeroed()
            };
            SendMessageW(
                list,
                LVM_SETITEMSTATE,
                usize::MAX,
                (&clear as *const LVITEMW) as LPARAM,
            );
            if let Some(index) = selected {
                let item = LVITEMW {
                    stateMask: LVIS_SELECTED | LVIS_FOCUSED,
                    state: LVIS_SELECTED | LVIS_FOCUSED,
                    ..zeroed()
                };
                SendMessageW(
                    list,
                    LVM_SETITEMSTATE,
                    index,
                    (&item as *const LVITEMW) as LPARAM,
                );
            }
            InvalidateRect(list, null(), 1);
        }
        if selected.is_none() {
            self.pending_state = None;
            self.selected = None;
            self.detail_ticket.fetch_add(1, Ordering::Relaxed);
            self.reset_detail("Select an issue to see its details.");
            self.set_attachments(Vec::new());
        }
        self.notice(&format!(
            "{} of {} issues",
            self.visible.len(),
            self.issues.len()
        ));
        self.update_actions();
    }

    fn select_issue(&mut self) {
        let index = unsafe {
            SendMessageW(
                self.controls.list,
                LVM_GETNEXTITEM,
                usize::MAX,
                LVNI_SELECTED as LPARAM,
            )
        };
        let key = self
            .visible
            .get(index as usize)
            .and_then(|&i| self.issues[i]["key"].as_str())
            .map(str::to_owned);
        if key == self.selected {
            return;
        }
        self.pending_state = None;
        if let Some(key) = &key {
            self.prioritize_workflow(key);
        }
        self.selected = key;
        self.load_detail();
        self.update_actions();
    }

    fn close_details(&mut self) {
        if self.selected.is_none() {
            return;
        }
        unsafe {
            let clear = LVITEMW {
                stateMask: LVIS_SELECTED,
                ..zeroed()
            };
            SendMessageW(
                self.controls.list,
                LVM_SETITEMSTATE,
                usize::MAX,
                (&clear as *const LVITEMW) as LPARAM,
            );
            SetFocus(self.controls.list);
        }
        self.select_issue();
    }

    fn load_detail(&mut self) {
        self.detail_ticket.fetch_add(1, Ordering::Relaxed);
        self.comments.clear();
        self.changelog = None;
        self.changelog_formatted = false;
        self.image_attachments.clear();
        self.set_attachments(Vec::new());
        let issue = self.selected.as_deref().and_then(|key| {
            self.issues
                .iter()
                .find(|issue| issue["key"].as_str() == Some(key))
        });
        if let Some(issue) = issue {
            let ticket = self.detail_ticket.load(Ordering::Relaxed);
            if let Some(client) = &self.client {
                if let Ok(detail) = client.call("cached_detail", issue) {
                    if detail.is_object() {
                        self.show_detail(&detail, ticket);
                        return;
                    }
                }
            }
            self.pane.borrow_mut().loading(issue);
            self.redraw_detail();
            self.request("detail", json!({"key": issue["key"]}), Tag::Detail(ticket));
        } else {
            self.reset_detail("Select an issue to see its details.");
        }
    }

    fn show_detail(&mut self, detail: &Value, ticket: u64) {
        self.comments = array(&detail["comments"]).to_vec();
        self.changelog = detail["changelog"].as_str().map(str::to_owned);
        self.changelog_formatted = detail["changelog_formatted"] == true;
        self.set_attachments(array(&detail["attachments"]).to_vec());
        let images = self.pane.borrow_mut().issue(detail);
        self.redraw_detail();
        for id in images {
            self.request("preview", json!({"id": id}), Tag::Preview(ticket, id));
        }
        let plan = &detail["inline_media"];
        if let Some(ids) = plan["ids"].as_array() {
            let ids = ids
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            self.request("resolve_media", plan.clone(), Tag::Media(ticket, ids));
        }
        self.update_actions();
    }

    unsafe fn list_cell(&self, lparam: LPARAM) {
        let item = &mut (*(lparam as *mut NMLVDISPINFOW)).item;
        if item.mask & LVIF_TEXT == 0 || item.pszText.is_null() || item.cchTextMax <= 0 {
            return;
        }
        let value = self
            .visible
            .get(item.iItem as usize)
            .and_then(|&i| self.issues.get(i))
            .and_then(|issue| {
                COLUMNS
                    .get(item.iSubItem as usize)
                    .map(|name| &issue[*name])
            });
        let display = match value {
            Some(Value::String(text)) => Cow::Borrowed(text.as_str()),
            Some(Value::Number(number)) => Cow::Owned(number.to_string()),
            _ if item.iSubItem == 3 => Cow::Borrowed("Unassigned"),
            _ => Cow::Borrowed(""),
        };
        let buffer = std::slice::from_raw_parts_mut(item.pszText, item.cchTextMax as usize);
        let mut length = 0;
        for (output, word) in buffer
            .iter_mut()
            .take(item.cchTextMax as usize - 1)
            .zip(display.encode_utf16())
        {
            *output = word;
            length += 1;
        }
        buffer[length] = 0;
    }

    fn command(&mut self, parameter: WPARAM) {
        let control = parameter as u16;
        let notification = (parameter >> 16) as u16 as u32;
        match (control, notification) {
            (SETTINGS, _) => self.configure(),
            (REFRESH, _) => self.refresh(),
            (SPRINT, CBN_SELCHANGE) => self.select_sprint(true),
            (ASSIGNEE, CBN_SELCHANGE) => self.select_assignee(),
            (STATUS, _) => self.change_status(),
            (POINTS, _) => self.change_points(),
            (WORK, _) => self.log_work(),
            (LIVE, _) => self.open_jira(),
            (DOWNLOAD, _) => self.download(),
            (DOWNLOAD_ALL, _) => self.download_all(),
            (CLOSE_DETAILS, _) => self.close_details(),
            (COMMENT, _) => self.add_comment(None),
            _ => {}
        }
    }

    fn complete(&mut self, response: Completion) {
        if response.generation != self.generation {
            return;
        }
        match (response.tag, response.result) {
            (Tag::Sprints(wanted), result) => {
                self.loading = false;
                match result {
                    Ok(value) => {
                        self.sprints = array(&value).to_vec();
                        let names: Vec<_> = self
                            .sprints
                            .iter()
                            .map(|item| {
                                let name = value_str(&item["name"]);
                                if item["state"] == "closed" {
                                    format!("{name} (Closed)")
                                } else {
                                    name.to_owned()
                                }
                            })
                            .collect();
                        set_combo(self.controls.sprint, names.iter().map(String::as_str));
                        if let Some(index) =
                            self.sprints.iter().position(|s| s["id"].as_u64() == wanted)
                        {
                            choose(self.controls.sprint, index);
                        }
                        self.select_sprint(false);
                    }
                    Err(error) => self.notice(&error),
                }
                self.update_actions();
            }
            (Tag::Issues(sprint), result) if self.loaded_sprint == Some(sprint) => {
                self.loading = false;
                match result {
                    Ok(value) => {
                        self.can_edit_points = value["can_edit_points"] == true;
                        self.issues = array(&value["issues"]).to_vec();
                        self.populate_assignees();
                        self.filter();
                        self.prefetch_workflows();
                        if self.selected.is_some() {
                            self.load_detail();
                        }
                    }
                    Err(error) => self.notice(&error),
                }
                self.update_actions();
            }
            (Tag::Detail(ticket), result)
                if ticket == self.detail_ticket.load(Ordering::Relaxed) =>
            {
                match result {
                    Ok(detail) => self.show_detail(&detail, ticket),
                    Err(error) => self.reset_detail(&error),
                }
                self.update_actions();
            }
            (Tag::Media(ticket, ids), result)
                if ticket == self.detail_ticket.load(Ordering::Relaxed) =>
            {
                let mapping = result.unwrap_or_default();
                for id in ids {
                    if let Some(attachment) = mapping[&id].as_str() {
                        self.image_attachments
                            .insert(id.clone(), attachment.to_owned());
                        self.request(
                            "preview",
                            json!({"id": attachment}),
                            Tag::Preview(ticket, id),
                        );
                    } else {
                        self.pane.borrow_mut().preview(&id, None);
                    }
                }
                self.redraw_detail();
            }
            (Tag::Preview(ticket, id), result)
                if ticket == self.detail_ticket.load(Ordering::Relaxed) =>
            {
                self.pane
                    .borrow_mut()
                    .preview(&id, result.as_ref().ok().and_then(Value::as_str));
                self.redraw_detail();
            }
            (Tag::Workflow(ticket), result) if ticket == self.workflow_ticket => {
                if let Err(error) = result {
                    if self.pending_state.take().is_some() {
                        self.error(&error);
                    }
                }
                self.load_workflow_batch();
                if self.pending_state.is_some() && self.pending_state == self.selected {
                    self.present_transition();
                }
            }
            (Tag::Today(ticket), result) if ticket == self.today_ticket => match result {
                Ok(value) => self.set_today(&format!("Today · {}", value_str(&value["display"]))),
                Err(error) => {
                    self.set_today("Today · Unavailable");
                    self.notice(&error);
                }
            },
            (
                Tag::Edit {
                    message,
                    refresh,
                    operation,
                },
                result,
            ) => {
                self.editing = false;
                self.update_actions();
                match result {
                    Ok(_) => {
                        self.notice(message);
                        if operation == "worklog" {
                            self.refresh_today(false);
                        }
                        if refresh {
                            if let Some(sprint) = self.loaded_sprint {
                                self.load_issues(sprint);
                            }
                        }
                    }
                    Err(error) => {
                        if operation == "transition" {
                            if let Some(sprint) = self.loaded_sprint {
                                self.load_issues(sprint);
                            }
                        }
                        self.error(&error);
                    }
                }
            }
            (Tag::Comment(key), result) => {
                self.editing = false;
                self.update_actions();
                match result {
                    Ok(outcome) => {
                        self.notice(
                            match (outcome["reply"] == true, outcome["threaded"] == true) {
                                (true, true) => "Reply added.",
                                (true, false) => "Jira added your reply as a new comment.",
                                _ => "Comment added.",
                            },
                        );
                        if self.selected.as_deref() == Some(key.as_str()) {
                            self.pane.borrow_mut().keep_position();
                            self.load_detail();
                        }
                    }
                    Err(error) => self.error(&error),
                }
            }
            (Tag::Changelog(key), result) => {
                self.editing = false;
                self.update_actions();
                match result {
                    Ok(_) => {
                        self.notice("Changelog saved.");
                        if self.selected.as_deref() == Some(key.as_str()) {
                            self.pane.borrow_mut().keep_position();
                            self.load_detail();
                        }
                    }
                    Err(error) => self.error(&error),
                }
            }
            (Tag::People, Ok(people)) => {
                self.people = array(&people)
                    .iter()
                    .map(|person| value_str(&person["name"]).to_owned())
                    .collect();
            }
            (Tag::People, Err(_)) | (Tag::Prefetch, _) => {}
            (Tag::OpenFile(name), result) => match result {
                Ok(path) => {
                    self.notice(&format!("Opened {name}."));
                    unsafe {
                        ShellExecuteW(
                            self.window,
                            wide("open").as_ptr(),
                            wide(value_str(&path)).as_ptr(),
                            null(),
                            null(),
                            SW_SHOWNORMAL,
                        );
                    }
                }
                Err(error) => self.error(&error),
            },
            (Tag::Download(filename), result) => {
                self.downloading = false;
                self.update_actions();
                match result {
                    Ok(_) => self.notice(&format!("Saved {filename}.")),
                    Err(error) => self.error(&error),
                }
            }
            (Tag::DownloadAll(key), result) => {
                self.downloading = false;
                self.update_actions();
                match result {
                    Ok(value) => {
                        let saved = array(&value["saved"]).len();
                        let failed = array(&value["failed"]);
                        let outcome = if saved == 1 {
                            "Saved 1 attachment".into()
                        } else {
                            format!("Saved {saved} attachments")
                        };
                        if failed.is_empty() {
                            self.notice(&format!("{outcome} to Downloads/{key}."));
                        } else {
                            self.notice(&format!("{outcome}. {} failed.", failed.len()));
                            let errors = failed
                                .iter()
                                .map(|file| {
                                    format!(
                                        "{} — {}",
                                        value_str(&file["name"]),
                                        value_str(&file["error"])
                                    )
                                })
                                .collect::<Vec<_>>()
                                .join(
                                    "
",
                                );
                            show_message(self.window, &errors);
                        }
                    }
                    Err(error) => self.error(&error),
                }
            }
            _ => {}
        }
    }

    fn change_points(&mut self) {
        let Some(key) = self.selected.clone() else {
            return;
        };
        let value = self
            .issues
            .iter()
            .find(|issue| issue["key"].as_str() == Some(key.as_str()))
            .and_then(|issue| issue["points"].as_number())
            .map(ToString::to_string)
            .unwrap_or_default();
        let fields = [Field("Points (blank to clear)".into(), Input::Text(value))];
        if let Some(answers) = form::show(
            self.window,
            &format!("Story Points for {key}"),
            "Save",
            &fields,
        ) {
            if let [Answer::Text(value)] = answers.as_slice() {
                self.edit(
                    "points",
                    json!({"key": key, "value": value}),
                    "Story points saved.",
                    true,
                );
            }
        }
    }

    fn log_work(&mut self) {
        let Some(key) = self.selected.clone() else {
            return;
        };
        let fields = [
            Field("Time (e.g. 1h 30m)".into(), Input::Text(String::new())),
            Field("Comment (optional)".into(), Input::Text(String::new())),
        ];
        if let Some(answers) = form::show(
            self.window,
            &format!("Log Work for {key}"),
            "Log Work",
            &fields,
        ) {
            if let [Answer::Text(time), Answer::Text(comment)] = answers.as_slice() {
                self.edit(
                    "worklog",
                    json!({"key": key, "time": time, "comment": comment}),
                    "Work logged.",
                    false,
                );
            }
        }
    }

    /// Adds a comment, or a reply to the comment at `answering`. Replies join the
    /// comment's thread and mention its author.
    fn add_comment(&mut self, answering: Option<usize>) {
        let Some(key) = self.selected.clone() else {
            return;
        };
        if self.editing {
            return;
        }
        let target = answering
            .and_then(|index| self.comments.get(index))
            .cloned();
        let (title, button) = match &target {
            Some(comment) => (
                format!("Reply to {}", value_str(&comment["author"])),
                "Reply",
            ),
            None => (format!("Add Comment to {key}"), "Comment"),
        };
        // A reply starts with a mention of the answered author, as in Jira.
        let text = target
            .as_ref()
            .map(|comment| format!("@{} ", value_str(&comment["author"])))
            .unwrap_or_default();
        let people = self.people.clone();
        let fields = [Field("Comment".into(), Input::Comment { text, people })];
        let Some(answers) = form::show(self.window, &title, button, &fields) else {
            return;
        };
        let [Answer::Text(text)] = answers.as_slice() else {
            return;
        };
        let mut args = json!({"key": key, "text": text});
        if let Some(comment) = target {
            args["thread"] = comment["thread"].clone();
            args["mentions"] = json!([{"id": comment["author_id"], "name": comment["author"]}]);
        }
        self.editing = true;
        self.update_actions();
        self.notice("Saving to Jira…");
        self.request("comment", args, Tag::Comment(key));
    }

    fn edit_changelog(&mut self) {
        let (Some(key), Some(current)) = (self.selected.clone(), self.changelog.clone()) else {
            return;
        };
        if self.editing {
            return;
        }
        let input = Input::Comment {
            text: current.clone(),
            people: Vec::new(),
        };
        let fields = [Field("Changelog".into(), input)];
        // The form has no room for a note, so the title warns about lost formatting.
        let title = if self.changelog_formatted {
            format!("Changelog for {key} (saving removes formatting)")
        } else {
            format!("Changelog for {key}")
        };
        let Some(answers) = form::show(self.window, &title, "Save", &fields) else {
            return;
        };
        let [Answer::Text(text)] = answers.as_slice() else {
            return;
        };
        if !changed(text, Some(&current)) {
            return;
        }
        self.editing = true;
        self.update_actions();
        self.notice("Saving to Jira…");
        let args = json!({"key": key, "text": text});
        self.request("changelog", args, Tag::Changelog(key));
    }

    /// Opens the full attachment behind an inline image in the default viewer.
    fn open_image(&mut self, line: usize) {
        let Some(id) = self.pane.borrow().image_at(line).map(str::to_owned) else {
            return;
        };
        let attachment = self.image_attachments.get(&id).cloned().unwrap_or(id);
        let name = self
            .attachments
            .iter()
            .find(|item| item["id"].as_str() == Some(attachment.as_str()))
            .map_or("Image", |item| value_str(&item["name"]))
            .to_owned();
        self.notice(&format!("Opening {name}…"));
        self.request(
            "attachment_file",
            json!({"id": attachment, "name": name}),
            Tag::OpenFile(name),
        );
    }

    fn set_today(&self, value: &str) {
        unsafe {
            SetWindowTextW(self.controls.today, wide(value).as_ptr());
        }
    }

    fn refresh_today(&mut self, reset: bool) {
        let Some(client) = &self.client else { return };
        if reset {
            self.set_today("Today · —");
        }
        self.today_ticket = self.today_ticket.wrapping_add(1);
        unsafe {
            KillTimer(self.window, TODAY_TIMER);
            if let Some(delay) = client
                .call("today_rollover", &Value::Null)
                .ok()
                .and_then(|value| value.as_u64())
            {
                SetTimer(
                    self.window,
                    TODAY_TIMER,
                    (delay + 100).min(u32::MAX as u64) as u32,
                    None,
                );
            }
        }
        self.request("today_work", Value::Null, Tag::Today(self.today_ticket));
    }

    /// Loads the details of the sprint's issues in the background, so opening one needs no
    /// request. It starts together with the sprint's rows. When the rows are already known,
    /// such as after an edit, it skips issues that are cached.
    fn prefetch_details(&self, sprint: u64) {
        let mut args = json!({"sprint": sprint});
        let keys: Vec<_> = self
            .issues
            .iter()
            .filter_map(|issue| issue["key"].as_str())
            .collect();
        if !keys.is_empty() {
            args["keys"] = json!(keys);
        }
        self.request("prefetch_details", args, Tag::Prefetch);
    }

    fn prefetch_workflows(&mut self) {
        self.workflow_ticket = self.workflow_ticket.wrapping_add(1);
        self.workflow_pending = self.issues.iter().map(workflow_issue).collect();
        if let Some(key) = self.selected.clone() {
            self.prioritize_workflow(&key);
        }
        self.load_workflow_batch();
    }

    fn prioritize_workflow(&mut self, key: &str) {
        if let Some(index) = self
            .workflow_pending
            .iter()
            .position(|issue| issue["key"] == key)
        {
            if index != 0 {
                if let Some(issue) = self.workflow_pending.remove(index) {
                    self.workflow_pending.push_front(issue);
                }
            }
        }
    }

    fn load_workflow_batch(&mut self) {
        if self.workflow_pending.is_empty() {
            return;
        }
        let count = self.workflow_pending.len().min(4);
        let batch: Vec<_> = self.workflow_pending.drain(..count).collect();
        self.request(
            "prefetch_transitions",
            json!({"issues": batch}),
            Tag::Workflow(self.workflow_ticket),
        );
    }

    fn change_status(&mut self) {
        let Some(key) = self.selected.clone() else {
            return;
        };
        if !self.present_transition() {
            self.pending_state = Some(key.clone());
            self.prioritize_workflow(&key);
            self.notice(&format!("Preparing states for {key}…"));
        }
    }

    fn present_transition(&mut self) -> bool {
        if self.editing {
            return false;
        }
        let (Some(key), Some(client)) = (self.selected.clone(), &self.client) else {
            return false;
        };
        let Some(issue) = self.issues.iter().find(|issue| issue["key"] == key) else {
            return false;
        };
        match client.call("transition_options", &workflow_issue(issue)) {
            Ok(value) if value.is_null() => false,
            Ok(value) => {
                self.pending_state = None;
                self.choose_transition(&key, array(&value));
                true
            }
            Err(error) => {
                self.pending_state = None;
                self.error(&error);
                true
            }
        }
    }

    fn choose_transition(&mut self, key: &str, transitions: &[Value]) {
        if transitions.is_empty() {
            self.notice(&format!("Jira has no available transitions for {key}."));
            return;
        }
        let names = transitions
            .iter()
            .map(|transition| {
                let state = value_str(&transition["status"]);
                let name = value_str(&transition["name"]);
                if state == name {
                    state.to_owned()
                } else {
                    format!("{state} · {name}")
                }
            })
            .collect();
        let fields = [Field("Move to".into(), Input::Choice(names))];
        let Some(answers) = form::show(
            self.window,
            &format!("Change State for {key}"),
            "Continue",
            &fields,
        ) else {
            return;
        };
        let [Answer::Choice(index)] = answers.as_slice() else {
            return;
        };
        let Some(option) = transitions.get(*index) else {
            return;
        };
        let required = array(&option["required"]);
        if required.iter().any(|field| field["kind"] == "unsupported") {
            self.error("This transition requires fields you can enter with Open in Jira.");
            return;
        }
        let mut fields: Vec<_> = required
            .iter()
            .map(|field| {
                let input = if field["kind"] == "choice" {
                    Input::Choice(
                        array(&field["options"])
                            .iter()
                            .map(|choice| value_str(&choice["label"]).into())
                            .collect(),
                    )
                } else {
                    Input::Text(String::new())
                };
                Field(value_str(&field["label"]).into(), input)
            })
            .collect();
        // A workflow validator can require the Changelog, so offer it whenever Jira shows it.
        let offers_changelog = option["changelog"] == true;
        if offers_changelog {
            let text = self.changelog.clone().unwrap_or_default();
            let input = Input::Comment {
                text,
                people: Vec::new(),
            };
            fields.push(Field("Changelog".into(), input));
        }
        let mut values = Map::new();
        let mut changelog = None;
        if !fields.is_empty() {
            let title = if required.is_empty() {
                format!("Move {key} to {}", value_str(&option["status"]))
            } else {
                "Required Transition Fields".into()
            };
            let Some(answers) = form::show(self.window, &title, "Move Issue", &fields) else {
                return;
            };
            if offers_changelog {
                if let Some(Answer::Text(text)) = answers.get(required.len()) {
                    changelog = changed(text, self.changelog.as_deref()).then(|| text.clone());
                }
            }
            for (field, answer) in required.iter().zip(answers) {
                let value = match answer {
                    Answer::Choice(index) => field["options"][index]["value"].clone(),
                    Answer::Text(value) => json!(value),
                };
                values.insert(
                    value_str(&field["key"]).into(),
                    json!({"kind": field["kind"], "value": value}),
                );
            }
        }
        let mut args = json!({"key": key, "id": option["id"], "fields": values});
        if let Some(text) = changelog {
            args["changelog"] = json!(text);
        }
        self.edit("transition", args, "Issue moved.", true);
    }

    fn edit(&mut self, operation: &'static str, args: Value, message: &'static str, refresh: bool) {
        self.pending_state = None;
        self.editing = true;
        self.update_actions();
        self.notice("Saving to Jira…");
        self.request(
            operation,
            args,
            Tag::Edit {
                message,
                refresh,
                operation,
            },
        );
    }

    fn download(&mut self) {
        let selection =
            selected_index(self.controls.attachments).and_then(|i| self.attachments.get(i));
        let Some(attachment) = selection else { return };
        let filename = value_str(&attachment["name"]).to_owned();
        if let Some(path) = unsafe { form::save_file(self.window, &filename) } {
            self.downloading = true;
            self.update_actions();
            self.notice(&format!("Downloading {filename}…"));
            self.request(
                "download",
                json!({"id": attachment["id"], "path": path}),
                Tag::Download(filename),
            );
        }
    }

    fn download_all(&mut self) {
        if self.downloading || self.attachments.is_empty() {
            return;
        }
        let Some(key) = self.selected.clone() else {
            return;
        };
        let Some(directory) = downloads_folder() else {
            self.error("Could not locate your Downloads folder.");
            return;
        };
        self.downloading = true;
        self.update_actions();
        self.notice(&format!("Downloading {key} attachments…"));
        self.request(
            "download_all",
            json!({"key": key, "directory": directory}),
            Tag::DownloadAll(key),
        );
    }

    fn open_jira(&self) {
        let Some(key) = &self.selected else { return };
        let Some(host) = jiralight::site_host(&self.settings.site) else {
            return;
        };
        let target = format!("https://{host}/browse/{key}");
        unsafe {
            ShellExecuteW(
                self.window,
                wide("open").as_ptr(),
                wide(&target).as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            );
        }
    }

    fn set_attachments(&mut self, attachments: Vec<Value>) {
        self.attachments = attachments;
        if self.attachments.is_empty() {
            set_combo(self.controls.attachments, ["No attachments"].into_iter());
        } else {
            set_combo(
                self.controls.attachments,
                self.attachments.iter().map(|item| value_str(&item["name"])),
            );
        }
        self.update_actions();
    }

    fn update_actions(&self) {
        let c = &self.controls;
        let selected = self.selected.is_some();
        let ready = selected && !self.loading && !self.editing;
        unsafe {
            let detail_visible = GetWindowLongW(c.detail, GWL_STYLE) as u32 & WS_VISIBLE != 0;
            if detail_visible != selected {
                self.layout();
            }
            EnableWindow(
                c.sprint,
                (!self.sprints.is_empty() && !self.loading && !self.editing).into(),
            );
            EnableWindow(
                c.assignee,
                (!self.issues.is_empty() || self.view_filters.assignee.is_some()).into(),
            );
            EnableWindow(
                c.refresh,
                (self.client.is_some() && !self.loading && !self.editing).into(),
            );
            EnableWindow(c.status, ready.into());
            EnableWindow(c.points, (ready && self.can_edit_points).into());
            EnableWindow(c.work, ready.into());
            EnableWindow(c.comment, ready.into());
            EnableWindow(c.live, selected.into());
            EnableWindow(c.attachments, (!self.attachments.is_empty()).into());
            EnableWindow(
                c.download,
                (!self.attachments.is_empty() && !self.downloading).into(),
            );
            EnableWindow(
                c.download_all,
                (!self.attachments.is_empty() && !self.downloading).into(),
            );
        }
    }

    fn reset_detail(&self, message: &str) {
        self.pane.borrow_mut().reset(message);
        self.redraw_detail();
    }
    fn redraw_detail(&self) {
        unsafe {
            InvalidateRect(self.controls.detail, null(), 0);
        }
    }
    fn notice(&self, message: &str) {
        unsafe {
            SetWindowTextW(self.controls.notice, wide(message).as_ptr());
        }
    }
    fn error(&self, error: &str) {
        self.notice(error);
        show_message(self.window, error);
    }
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // WM_DESTROY must not depend on borrowing App: a close can arrive while a
    // command handler holds that borrow, which otherwise prevents the message
    // loop from receiving WM_QUIT.
    if message == WM_DESTROY {
        PostQuitMessage(0);
        return 0;
    }
    if message == WM_NCCREATE {
        let create = &*(lparam as *const CREATESTRUCTW);
        SetWindowLongPtrW(window, GWLP_USERDATA, create.lpCreateParams as isize);
    }
    let pointer = GetWindowLongPtrW(window, GWLP_USERDATA) as *const RefCell<App>;
    if let Some(state) = pointer.as_ref() {
        if let Ok(mut app) = state.try_borrow_mut() {
            match message {
                WM_CREATE => {
                    app.create(window);
                    return 0;
                }
                WM_SIZE => {
                    app.layout();
                    return 0;
                }
                LAYOUT => {
                    app.layout();
                    return 0;
                }
                WM_GETMINMAXINFO => {
                    let info = &mut *(lparam as *mut MINMAXINFO);
                    info.ptMinTrackSize = POINT { x: 810, y: 440 };
                    return 0;
                }
                WM_NOTIFY => {
                    let notification = &*(lparam as *const NMHDR);
                    if notification.hwndFrom == app.controls.list {
                        if notification.code == LVN_GETDISPINFOW {
                            app.list_cell(lparam);
                        }
                        if notification.code == LVN_ITEMCHANGED
                            || notification.code == LVN_ODSTATECHANGED
                        {
                            PostMessageW(window, SELECT, 0, 0);
                        }
                    }
                    return 0;
                }
                START => app.start(),
                SELECT => app.select_issue(),
                REPLY => app.add_comment(Some(wparam)),
                OPEN_IMAGE => app.open_image(wparam),
                EDIT_CHANGELOG => app.edit_changelog(),
                WM_TIMER if wparam == TODAY_TIMER => app.refresh_today(true),
                WM_TIMECHANGE => app.refresh_today(true),
                WM_COMMAND => app.command(wparam),
                RESPONSE => {}
                _ => return DefWindowProcW(window, message, wparam, lparam),
            }
            while let Ok(result) = app.responses.try_recv() {
                app.complete(result);
            }
            return 0;
        }
    }
    if message == WM_SIZE {
        // A resize can arrive during an App callback. Retry after it returns.
        PostMessageW(window, LAYOUT, 0, 0);
        return 0;
    }
    DefWindowProcW(window, message, wparam, lparam)
}

/// Whether edited text differs from a field's known value. An unknown value counts
/// as empty, so a field that was never loaded is not cleared by accident.
fn changed(text: &str, current: Option<&str>) -> bool {
    text.trim() != current.unwrap_or_default().trim()
}

fn workflow_issue(issue: &Value) -> Value {
    json!({"key": issue["key"], "status_id": issue["status_id"]})
}

fn downloads_folder() -> Option<String> {
    let mut buffer = null_mut();
    unsafe {
        let status = SHGetKnownFolderPath(
            &FOLDERID_Downloads,
            KF_FLAG_DONT_VERIFY as u32,
            null_mut(),
            &mut buffer,
        );
        let path = if status >= 0 && !buffer.is_null() {
            let count = (0..).take_while(|index| *buffer.add(*index) != 0).count();
            String::from_utf16(std::slice::from_raw_parts(buffer, count)).ok()
        } else {
            None
        };
        CoTaskMemFree(buffer.cast());
        path
    }
}

fn instance() -> HINSTANCE {
    unsafe { GetModuleHandleW(null()) }
}

unsafe fn control(window: HWND, class: &str, label: &str, styles: u32, id: u16) -> HWND {
    let control = CreateWindowExW(
        0,
        wide(class).as_ptr(),
        wide(label).as_ptr(),
        WS_CHILD | WS_VISIBLE | styles,
        0,
        0,
        0,
        0,
        window,
        id as usize as HMENU,
        instance(),
        null(),
    );
    SendMessageW(
        control,
        WM_SETFONT,
        GetStockObject(DEFAULT_GUI_FONT) as WPARAM,
        1,
    );
    control
}
fn set_combo<'a>(handle: HWND, names: impl Iterator<Item = &'a str>) {
    unsafe {
        SendMessageW(handle, CB_RESETCONTENT, 0, 0);
        for name in names {
            SendMessageW(handle, CB_ADDSTRING, 0, wide(name).as_ptr() as LPARAM);
        }
        SendMessageW(handle, CB_SETCURSEL, 0, 0);
    }
}
fn selected_index(handle: HWND) -> Option<usize> {
    unsafe { SendMessageW(handle, CB_GETCURSEL, 0, 0).try_into().ok() }
}
fn choose(handle: HWND, index: usize) {
    unsafe {
        SendMessageW(handle, CB_SETCURSEL, index, 0);
    }
}
fn show_message(window: HWND, message: &str) {
    unsafe {
        MessageBoxW(
            window,
            wide(message).as_ptr(),
            wide("JiraLight").as_ptr(),
            MB_OK | MB_ICONWARNING,
        );
    }
}
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}
unsafe fn text(control: HWND) -> String {
    let length = GetWindowTextLengthW(control);
    let mut buffer = vec![0u16; length.max(0) as usize + 1];
    let actual = GetWindowTextW(control, buffer.as_mut_ptr(), buffer.len() as i32).max(0) as usize;
    String::from_utf16_lossy(&buffer[..actual])
}
fn value_str(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}
fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}
