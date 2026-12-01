use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::Value;
use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ops::Range;
use std::ptr::{null, null_mut};
use std::rc::Rc;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::{Gdi::*, GdiPlus::*};
use windows_sys::Win32::System::{DataExchange::*, Memory::*, Ole::CF_UNICODETEXT};
use windows_sys::Win32::UI::Controls::SetScrollInfo;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::{SHCreateMemStream, ShellExecuteW};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::rich::{Fonts, LinkHit, Paragraph, TextHit, BOLD, TITLE};
use super::{instance, wide, EDIT_CHANGELOG, OPEN_IMAGE, REPLY};

/// Link target prefix for a comment's Reply action. The suffix is the comment's index.
const REPLY_LINK: &str = "jiralight:reply:";
/// Link target prefix for an inline image. The suffix is the image's line index.
const IMAGE_LINK: &str = "jiralight:image:";
/// Link target prefix for the Changelog row's Edit action. The suffix is always 0.
const CHANGELOG_LINK: &str = "jiralight:changelog:";
const SELECTION_TIMER: usize = 1;

type TextPosition = (usize, usize);

struct Press {
    point: POINT,
    link: Option<Rc<str>>,
    dragged: bool,
}

pub(super) struct Pane {
    lines: Vec<Line>,
    links: Vec<LinkHit>,
    text_hits: Vec<(usize, Vec<TextHit>)>,
    selection: Option<(TextPosition, TextPosition)>,
    press: Option<Press>,
    scroll: i32,
    height: i32,
    /// Scroll position to restore when the issue reloads, such as after a new comment.
    restore: Option<i32>,
}
enum Line {
    Text(String, bool),
    Summary(String),
    Formatted(Paragraph),
    Rule,
    Property {
        label: String,
        value: String,
        shaded: bool,
        /// Shows an Edit link that posts `EDIT_CHANGELOG`.
        editable: bool,
    },
    Comment {
        author: String,
        timestamp: String,
        reply: bool,
        index: usize,
    },
    CommentEnd,
    Gap(i32),
    Image(String, Option<Rc<Picture>>),
}

struct Picture {
    pointer: *mut GpImage,
    stream: *mut c_void,
    width: i32,
    height: i32,
}
impl Drop for Picture {
    fn drop(&mut self) {
        unsafe {
            GdipDisposeImage(self.pointer);
            release(self.stream);
        }
    }
}

unsafe fn release(pointer: *mut c_void) {
    // IStream inherits IUnknown. Release is the third entry in its vtable.
    let vtable = *(pointer as *const *const *const c_void);
    let release: unsafe extern "system" fn(*mut c_void) -> u32 =
        std::mem::transmute(*vtable.add(2));
    release(pointer);
}

impl Picture {
    fn decode(encoded: &str) -> Option<Self> {
        let bytes = STANDARD.decode(encoded).ok()?;
        unsafe {
            let stream = SHCreateMemStream(bytes.as_ptr(), bytes.len().try_into().ok()?);
            if stream.is_null() {
                return None;
            }
            let mut pointer = null_mut();
            if GdipLoadImageFromStream(stream, &mut pointer) != Ok {
                release(stream);
                return None;
            }
            let (mut width, mut height) = (0, 0);
            let valid = GdipGetImageWidth(pointer, &mut width) == Ok
                && GdipGetImageHeight(pointer, &mut height) == Ok
                && (1..=6000).contains(&width)
                && (1..=6000).contains(&height)
                && u64::from(width) * u64::from(height) <= 16_000_000;
            if !valid {
                GdipDisposeImage(pointer);
                release(stream);
                return None;
            }
            Some(Self {
                pointer,
                stream,
                width: width as i32,
                height: height as i32,
            })
        }
    }
}

impl Pane {
    pub fn new() -> RefCell<Self> {
        RefCell::new(Self {
            lines: Vec::new(),
            links: Vec::new(),
            text_hits: Vec::new(),
            selection: None,
            press: None,
            scroll: 0,
            height: 0,
            restore: None,
        })
    }

    pub unsafe fn create(window: HWND, state: &RefCell<Self>) -> HWND {
        let name = wide("JiraLightDetails");
        let class = WNDCLASSW {
            lpszClassName: name.as_ptr(),
            hInstance: instance(),
            lpfnWndProc: Some(proc),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            ..zeroed()
        };
        RegisterClassW(&class);
        CreateWindowExW(
            WS_EX_CLIENTEDGE,
            name.as_ptr(),
            null(),
            WS_CHILD | WS_VISIBLE | WS_VSCROLL | WS_TABSTOP,
            0,
            0,
            0,
            0,
            window,
            null_mut(),
            instance(),
            (state as *const RefCell<Self>).cast(),
        )
    }

    fn clear(&mut self) {
        self.lines.clear();
        self.links.clear();
        self.text_hits.clear();
        self.selection = None;
        self.press = None;
        self.scroll = 0;
    }

    pub fn reset(&mut self, message: &str) {
        self.restore = None;
        self.clear();
        self.line(message, false);
    }

    pub fn loading(&mut self, issue: &Value) {
        self.clear();
        self.header(issue);
        self.line("Loading issue details…", false);
    }

    fn header(&mut self, issue: &Value) {
        let priority = text(&issue["priority"]);
        let mut metadata = vec![text(&issue["key"]), text(&issue["status"])];
        let priority_label;
        if !priority.is_empty() {
            priority_label = format!("{priority} priority");
            metadata.push(&priority_label);
        }
        metadata.retain(|value| !value.is_empty());
        self.line(metadata.join("  ·  "), false);
        self.lines
            .push(Line::Summary(text(&issue["summary"]).into()));
    }

    pub fn keep_position(&mut self) {
        self.restore = Some(self.scroll);
    }

    pub fn issue(&mut self, data: &Value) -> Vec<String> {
        self.clear();
        // Painting clamps the position to the new content height.
        self.scroll = self.restore.take().unwrap_or(0);
        self.header(data);
        let fields = array(&data["fields"]);
        let mut previews = Vec::new();
        self.line("Description", true);
        self.blocks(&data["description"], "No description.", &mut previews);
        if !fields.is_empty() {
            self.lines.push(Line::Gap(16));
            self.line("Details", true);
            for (index, field) in fields.iter().enumerate() {
                let value = text(&field[1]);
                let label = text(&field[0]);
                self.lines.push(Line::Property {
                    editable: label == "Changelog" && data["changelog"].is_string(),
                    label: label.into(),
                    value: if value.is_empty() {
                        "—".into()
                    } else {
                        value.into()
                    },
                    shaded: index % 2 == 0,
                });
            }
            self.lines.push(Line::Gap(16));
        }
        let comments = array(&data["comments"]);
        self.line(
            if comments.is_empty() {
                "Comments".into()
            } else {
                format!("Comments ({})", comments.len())
            },
            true,
        );
        if comments.is_empty() {
            self.line("No comments.", false);
        }
        for (index, comment) in comments.iter().enumerate() {
            let author = comment["author"]
                .as_str()
                .unwrap_or("Unknown author")
                .to_owned();
            let timestamp = comment["created"]
                .as_i64()
                .map(local_time)
                .unwrap_or_default();
            let reply = comment["reply"] == true;
            self.lines.push(Line::Comment {
                author,
                timestamp,
                reply,
                index,
            });
            self.blocks(&comment["blocks"], "Empty comment.", &mut previews);
            self.lines.push(Line::CommentEnd);
        }
        previews
    }

    fn line(&mut self, text: impl Into<String>, heading: bool) {
        self.lines.push(Line::Text(text.into(), heading));
    }

    fn blocks(&mut self, blocks: &Value, empty: &str, previews: &mut Vec<String>) {
        if array(blocks).is_empty() {
            self.line(empty, false);
        }
        for block in array(blocks) {
            match block["kind"].as_str() {
                Some("text") => {
                    self.lines
                        .push(Line::Formatted(Paragraph::from_block(block)));
                }
                Some("rule") => self.lines.push(Line::Rule),
                Some("image" | "pending_image") => {
                    let id = text(&block["id"]);
                    if block["kind"] == "image" && !previews.iter().any(|entry| entry == id) {
                        previews.push(id.to_owned());
                    }
                    self.lines.push(Line::Image(id.into(), None));
                }
                _ => {}
            }
        }
    }

    pub fn preview(&mut self, id: &str, value: Option<&str>) {
        let decoded = value.and_then(Picture::decode).map(Rc::new);
        self.links.clear();
        self.text_hits.clear();
        if let Some(decoded) = decoded {
            for line in &mut self.lines {
                if let Line::Image(key, picture) = line {
                    if key == id {
                        *picture = Some(Rc::clone(&decoded));
                    }
                }
            }
        } else {
            // Keep text positions and image link indices stable when a preview fails.
            for line in &mut self.lines {
                if matches!(line, Line::Image(key, _) if key == id) {
                    *line = Line::Gap(0);
                }
            }
        }
    }

    /// Returns the ID of the inline image on a line, as shown by `IMAGE_LINK`.
    pub fn image_at(&self, index: usize) -> Option<&str> {
        match self.lines.get(index) {
            Some(Line::Image(id, Some(_))) => Some(id),
            _ => None,
        }
    }

    fn link_at(&self, point: POINT) -> Option<&str> {
        self.links
            .iter()
            .find(|hit| {
                point.x >= hit.rect.left
                    && point.x < hit.rect.right
                    && point.y >= hit.rect.top
                    && point.y < hit.rect.bottom
            })
            .map(|hit| hit.target.as_ref())
    }

    fn text_at(&self, point: POINT, nearest: bool) -> Option<TextPosition> {
        self.text_hits
            .iter()
            .flat_map(|(line, hits)| hits.iter().map(move |hit| (*line, hit)))
            .filter_map(|(line, hit)| {
                let rect = hit.rect;
                let y = (rect.top - point.y).max(point.y - (rect.bottom - 1)).max(0);
                let x = (rect.left - point.x).max(point.x - rect.right).max(0);
                (nearest || (x == 0 && y == 0)).then_some(((y, x), line, hit))
            })
            .min_by_key(|(distance, ..)| *distance)
            .map(|(_, line, hit)| (line, hit.offset_at(point.x)))
    }

    fn selected_range(&self) -> Option<Range<TextPosition>> {
        let (anchor, end) = self.selection?;
        (anchor != end).then(|| anchor.min(end)..anchor.max(end))
    }

    fn extend_selection(&mut self, point: POINT) -> bool {
        if let (Some((anchor, old_end)), Some(end)) = (self.selection, self.text_at(point, true)) {
            self.selection = Some((anchor, end));
            return end != old_end;
        }
        false
    }

    unsafe fn drag(&mut self, point: POINT) -> bool {
        let Some(press) = &mut self.press else {
            return false;
        };
        press.dragged |= (point.x - press.point.x).abs() >= GetSystemMetrics(SM_CXDRAG)
            || (point.y - press.point.y).abs() >= GetSystemMetrics(SM_CYDRAG);
        (press.dragged || press.link.is_none()) && self.extend_selection(point)
    }

    fn selected_text(&self) -> Option<Vec<u16>> {
        let range = self.selected_range()?;
        let mut result = Vec::new();
        for (index, line) in self
            .lines
            .iter()
            .enumerate()
            .take(range.end.0 + 1)
            .skip(range.start.0)
        {
            let Line::Formatted(paragraph) = line else {
                continue;
            };
            if index != range.start.0 {
                result.extend([13, 10]);
            }
            for (offset, unit) in paragraph.text().enumerate() {
                if range.contains(&(index, offset)) {
                    if unit == 10 {
                        result.push(13);
                    }
                    result.push(unit);
                }
            }
        }
        result.push(0);
        Some(result)
    }

    unsafe fn paint(&mut self, window: HWND) {
        let mut paint: PAINTSTRUCT = zeroed();
        let dc = BeginPaint(window, &mut paint);
        let mut bounds: RECT = zeroed();
        GetClientRect(window, &mut bounds);
        if dc.is_null() || bounds.right <= 0 || bounds.bottom <= 0 {
            EndPaint(window, &paint);
            return;
        }

        // Compose the background and content off-screen so scrolling never
        // exposes a cleared viewport while the issue is being drawn.
        let buffer = CreateCompatibleDC(dc);
        let bitmap = if buffer.is_null() {
            null_mut()
        } else {
            CreateCompatibleBitmap(dc, bounds.right, bounds.bottom)
        };
        let previous = if bitmap.is_null() {
            null_mut()
        } else {
            SelectObject(buffer, bitmap)
        };
        if previous.is_null() {
            self.draw(dc, bounds);
        } else {
            self.draw(buffer, bounds);
            let dirty = paint.rcPaint;
            BitBlt(
                dc,
                dirty.left,
                dirty.top,
                dirty.right - dirty.left,
                dirty.bottom - dirty.top,
                buffer,
                dirty.left,
                dirty.top,
                SRCCOPY,
            );
            SelectObject(buffer, previous);
        }
        if !bitmap.is_null() {
            DeleteObject(bitmap);
        }
        if !buffer.is_null() {
            DeleteDC(buffer);
        }
        EndPaint(window, &paint);

        let info = SCROLLINFO {
            cbSize: size_of::<SCROLLINFO>() as u32,
            fMask: SIF_RANGE | SIF_PAGE | SIF_POS | SIF_DISABLENOSCROLL,
            nMin: 0,
            nMax: (self.height - 1).max(0),
            nPage: bounds.bottom as u32,
            nPos: self.scroll,
            nTrackPos: 0,
        };
        SetScrollInfo(window, SB_VERT, &info, 1);
        let clamped = self.scroll.min((self.height - bounds.bottom).max(0));
        if clamped != self.scroll {
            self.scroll = clamped;
            self.links.clear();
            InvalidateRect(window, null(), 0);
        }
    }

    unsafe fn draw(&mut self, dc: HDC, bounds: RECT) {
        FillRect(dc, &bounds, GetSysColorBrush(COLOR_WINDOW));
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, GetSysColor(COLOR_WINDOWTEXT));
        let base = GetStockObject(DEFAULT_GUI_FONT);
        let mut fonts = Fonts::new(base);
        let old_font = SelectObject(dc, base);
        self.links.clear();
        self.text_hits.clear();
        let selection = self.selected_range();
        let mut graphics: *mut GpGraphics = null_mut();
        let mut top = 14 - self.scroll;
        let width = bounds.right - 28;
        let label_column = (width / 3).clamp(85, 125) + 14;
        let mut content_left = 14;
        let right = (bounds.right - 14).max(15);
        let muted = GetSysColor(COLOR_GRAYTEXT);
        let regular = GetSysColor(COLOR_WINDOWTEXT);
        for (index, line) in self.lines.iter().enumerate() {
            match line {
                Line::Property {
                    label,
                    value,
                    shaded,
                    editable,
                } => {
                    SelectObject(dc, base);
                    let action = wide("Edit");
                    let mut action_size = SIZE::default();
                    if *editable {
                        let length = action.len() as i32 - 1;
                        GetTextExtentPoint32W(dc, action.as_ptr(), length, &mut action_size);
                    }
                    let label_box = RECT {
                        left: 20,
                        right: label_column - 8,
                        top: top + 5,
                        bottom: bounds.bottom,
                    };
                    let value_box = RECT {
                        left: label_column,
                        right: right - 6 - if *editable { action_size.cx + 12 } else { 0 },
                        top: top + 5,
                        bottom: bounds.bottom,
                    };
                    let row_height = measure_text(dc, &wide(label), label_box).max(measure_text(
                        dc,
                        &wide(value),
                        value_box,
                    )) + 10;
                    if *shaded && top < bounds.bottom && top + row_height > 0 {
                        let row = RECT {
                            left: 14,
                            right,
                            top,
                            bottom: top + row_height,
                        };
                        FillRect(dc, &row, GetSysColorBrush(COLOR_BTNFACE));
                    }
                    draw_text(dc, label, label_box, muted);
                    draw_text(dc, value, value_box, regular);
                    if *editable && top < bounds.bottom && top + row_height > 0 {
                        let link = RECT {
                            left: right - 8 - action_size.cx,
                            right: right - 6,
                            top: top + 5,
                            bottom: top + 5 + action_size.cy,
                        };
                        draw_text(dc, "Edit", link, GetSysColor(COLOR_HOTLIGHT));
                        self.links.push(LinkHit {
                            rect: link,
                            target: format!("{CHANGELOG_LINK}0").into(),
                        });
                    }
                    top += row_height;
                }
                Line::Comment {
                    author,
                    timestamp,
                    reply,
                    index,
                } => {
                    // Replies are indented below the comment that starts their thread.
                    let indent = if *reply { 24 } else { 0 };
                    let rule = RECT {
                        left: 14 + indent,
                        right,
                        top: top + 2,
                        bottom: top + 3,
                    };
                    if rule.top < bounds.bottom && rule.bottom >= 0 {
                        FillRect(dc, &rule, GetSysColorBrush(COLOR_3DSHADOW));
                    }
                    top += 12;
                    content_left = 23 + indent;
                    SelectObject(dc, base);
                    let label = wide("Reply");
                    let mut size = SIZE::default();
                    GetTextExtentPoint32W(dc, label.as_ptr(), label.len() as i32 - 1, &mut size);
                    let action = RECT {
                        left: right - size.cx - 2,
                        right,
                        top,
                        bottom: top + size.cy,
                    };
                    if action.top < bounds.bottom && action.bottom > 0 {
                        draw_text(dc, "Reply", action, GetSysColor(COLOR_HOTLIGHT));
                        self.links.push(LinkHit {
                            rect: action,
                            target: format!("{REPLY_LINK}{index}").into(),
                        });
                    }
                    SelectObject(dc, fonts.get(BOLD));
                    let author_box = RECT {
                        left: content_left,
                        right: action.left - 12,
                        top,
                        bottom: bounds.bottom,
                    };
                    top += draw_text(dc, author, author_box, regular);
                    if !timestamp.is_empty() {
                        SelectObject(dc, base);
                        let time_box = RECT {
                            left: content_left,
                            right,
                            top,
                            bottom: bounds.bottom,
                        };
                        top += draw_text(dc, timestamp, time_box, muted);
                    }
                    top += 7;
                }
                Line::CommentEnd => {
                    content_left = 14;
                    top += 12;
                }
                Line::Gap(height) => top += height,
                Line::Image(_, Some(image)) => {
                    let available = (right - content_left).max(1);
                    let scale = (available as f64 / image.width as f64)
                        .min(340.0 / image.height as f64)
                        .min(1.0);
                    let width = (image.width as f64 * scale).max(1.0) as i32;
                    let height = (image.height as f64 * scale).max(1.0) as i32;
                    if top < bounds.bottom && top + height > 0 {
                        if graphics.is_null() {
                            GdipCreateFromHDC(dc, &mut graphics);
                        }
                        if !graphics.is_null() {
                            GdipDrawImageRectI(
                                graphics,
                                image.pointer,
                                content_left,
                                top,
                                width,
                                height,
                            );
                        }
                        // Clicking the image opens the full attachment.
                        self.links.push(LinkHit {
                            rect: RECT {
                                left: content_left,
                                top,
                                right: content_left + width,
                                bottom: top + height,
                            },
                            target: format!("{IMAGE_LINK}{index}").into(),
                        });
                    }
                    top += height + 12;
                }
                Line::Image(_, None) => {}
                Line::Formatted(paragraph) => {
                    let rect = RECT {
                        left: content_left,
                        right,
                        top,
                        bottom: bounds.bottom,
                    };
                    let range = selection.as_ref().map_or(0..0, |range| {
                        if index < range.start.0 || index > range.end.0 {
                            return 0..0;
                        }
                        let start = if index == range.start.0 {
                            range.start.1
                        } else {
                            0
                        };
                        let end = if index == range.end.0 {
                            range.end.1
                        } else {
                            usize::MAX
                        };
                        start..end
                    });
                    let mut hits = Vec::new();
                    top +=
                        paragraph.draw(dc, rect, &mut fonts, &mut self.links, &mut hits, range) + 7;
                    if !hits.is_empty() {
                        self.text_hits.push((index, hits));
                    }
                }
                Line::Rule => {
                    let rule = RECT {
                        left: content_left,
                        right,
                        top: top + 5,
                        bottom: top + 6,
                    };
                    if rule.top < bounds.bottom && rule.bottom >= 0 {
                        FillRect(dc, &rule, GetSysColorBrush(COLOR_3DSHADOW));
                    }
                    top += 12;
                }
                Line::Text(value, _) | Line::Summary(value) => {
                    let (style, spacing) = match line {
                        Line::Summary(_) => (TITLE | BOLD, 18),
                        Line::Text(_, true) => (BOLD, 9),
                        _ => (0, 6),
                    };
                    SelectObject(dc, fonts.get(style));
                    let rect = RECT {
                        left: content_left,
                        right,
                        top,
                        bottom: bounds.bottom,
                    };
                    top += draw_text(dc, value, rect, regular) + spacing;
                }
            }
        }
        self.height = top + self.scroll + 12;
        if !graphics.is_null() {
            GdipDeleteGraphics(graphics);
        }
        SelectObject(dc, old_font);
    }

    unsafe fn scroll(&mut self, window: HWND, message: u32, parameter: WPARAM) {
        let mut info = SCROLLINFO {
            cbSize: size_of::<SCROLLINFO>() as u32,
            fMask: SIF_ALL,
            ..zeroed()
        };
        GetScrollInfo(window, SB_VERT, &mut info);
        let current = self.scroll;
        let next = if message == WM_MOUSEWHEEL {
            let delta = (parameter >> 16) as i16 as i32;
            current - delta * 54 / 120
        } else {
            match (parameter & 0xffff) as i32 {
                SB_LINEUP => current - 20,
                SB_LINEDOWN => current + 20,
                SB_PAGEUP => current - info.nPage as i32,
                SB_PAGEDOWN => current + info.nPage as i32,
                SB_THUMBTRACK | SB_THUMBPOSITION => info.nTrackPos,
                SB_TOP => 0,
                SB_BOTTOM => self.height,
                _ => current,
            }
        };
        self.scroll = next.clamp(0, (self.height - info.nPage as i32).max(0));
        if self.scroll != current {
            self.links.clear();
            InvalidateRect(window, null(), 0);
        }
    }
}

unsafe extern "system" fn proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_ERASEBKGND {
        // WM_PAINT draws the background as part of the same frame.
        return 1;
    }
    if message == WM_NCCREATE {
        let create = &*(lparam as *const CREATESTRUCTW);
        SetWindowLongPtrW(window, GWLP_USERDATA, create.lpCreateParams as isize);
    }
    let pointer = GetWindowLongPtrW(window, GWLP_USERDATA) as *const RefCell<Pane>;
    if let Some(cell) = pointer.as_ref() {
        if let std::result::Result::Ok(mut pane) = cell.try_borrow_mut() {
            match message {
                WM_PAINT => {
                    pane.paint(window);
                    return 0;
                }
                WM_SIZE => {
                    pane.links.clear();
                    pane.text_hits.clear();
                    InvalidateRect(window, null(), 0);
                }
                WM_SETCURSOR if lparam as u16 == HTCLIENT as u16 => {
                    let mut point = POINT::default();
                    GetCursorPos(&mut point);
                    ScreenToClient(window, &mut point);
                    if pane.link_at(point).is_some() {
                        SetCursor(LoadCursorW(null_mut(), IDC_HAND));
                        return 1;
                    }
                    if pane.text_at(point, false).is_some() {
                        SetCursor(LoadCursorW(null_mut(), IDC_IBEAM));
                        return 1;
                    }
                }
                WM_LBUTTONDOWN => {
                    let point = mouse_point(lparam);
                    let position = pane.text_at(point, false);
                    pane.selection = position.map(|position| (position, position));
                    pane.press = Some(Press {
                        point,
                        link: pane.link_at(point).map(Rc::from),
                        dragged: false,
                    });
                    SetFocus(window);
                    SetCapture(window);
                    if position.is_some() {
                        SetTimer(window, SELECTION_TIMER, 50, None);
                    }
                    InvalidateRect(window, null(), 0);
                    return 0;
                }
                WM_MOUSEMOVE => {
                    if pane.drag(mouse_point(lparam)) {
                        InvalidateRect(window, null(), 0);
                    }
                }
                WM_TIMER if wparam == SELECTION_TIMER => {
                    if pane.press.is_none() {
                        KillTimer(window, SELECTION_TIMER);
                        return 0;
                    }
                    let mut point = POINT::default();
                    let mut bounds = RECT::default();
                    GetCursorPos(&mut point);
                    ScreenToClient(window, &mut point);
                    GetClientRect(window, &mut bounds);
                    let direction = if point.y < 0 {
                        SB_LINEUP
                    } else if point.y >= bounds.bottom {
                        SB_LINEDOWN
                    } else {
                        return 0;
                    };
                    if pane.drag(point) {
                        InvalidateRect(window, null(), 0);
                    }
                    pane.scroll(window, WM_VSCROLL, direction as WPARAM);
                    return 0;
                }
                WM_CAPTURECHANGED => {
                    pane.press = None;
                    KillTimer(window, SELECTION_TIMER);
                }
                WM_LBUTTONUP => {
                    let point = mouse_point(lparam);
                    if pane.drag(point) {
                        InvalidateRect(window, null(), 0);
                    }
                    let press = pane.press.take();
                    KillTimer(window, SELECTION_TIMER);
                    if GetCapture() == window {
                        ReleaseCapture();
                    }
                    if let Some(url) = press
                        .filter(|press| {
                            !press.dragged && pane.link_at(point) == press.link.as_deref()
                        })
                        .and_then(|press| press.link)
                    {
                        let action = [
                            (REPLY_LINK, REPLY),
                            (IMAGE_LINK, OPEN_IMAGE),
                            (CHANGELOG_LINK, EDIT_CHANGELOG),
                        ]
                        .into_iter()
                        .find_map(|(prefix, message)| {
                            let index = url.strip_prefix(prefix)?.parse::<usize>().ok()?;
                            Some((message, index))
                        });
                        if let Some((message, index)) = action {
                            PostMessageW(GetParent(window), message, index, 0);
                        } else if url.starts_with("https://") || url.starts_with("http://") {
                            ShellExecuteW(
                                window,
                                wide("open").as_ptr(),
                                wide(&url).as_ptr(),
                                null(),
                                null(),
                                SW_SHOWNORMAL,
                            );
                        }
                        return 0;
                    }
                    return 0;
                }
                WM_COPY | WM_KEYDOWN
                    if message == WM_COPY
                        || (wparam == b'C' as WPARAM && GetKeyState(VK_CONTROL as i32) < 0) =>
                {
                    if let Some(text) = pane.selected_text() {
                        copy_text(window, &text);
                    }
                    return 0;
                }
                WM_CONTEXTMENU => {
                    let text = pane.selected_text();
                    drop(pane);
                    if let Some(text) = text {
                        let mut point = mouse_point(lparam);
                        if lparam == -1 {
                            GetCursorPos(&mut point);
                        }
                        let menu = CreatePopupMenu();
                        if !menu.is_null() {
                            AppendMenuW(menu, MF_STRING, 1, wide("Copy").as_ptr());
                            let command = TrackPopupMenu(
                                menu,
                                TPM_RETURNCMD | TPM_RIGHTBUTTON,
                                point.x,
                                point.y,
                                0,
                                window,
                                null(),
                            );
                            DestroyMenu(menu);
                            if command == 1 {
                                copy_text(window, &text);
                            }
                        }
                    }
                    return 0;
                }
                WM_VSCROLL | WM_MOUSEWHEEL => {
                    pane.scroll(window, message, wparam);
                    return 0;
                }
                _ => {}
            }
        }
    }
    DefWindowProcW(window, message, wparam, lparam)
}

fn mouse_point(lparam: LPARAM) -> POINT {
    POINT {
        x: lparam as i16 as i32,
        y: (lparam >> 16) as i16 as i32,
    }
}

unsafe fn copy_text(window: HWND, text: &[u16]) {
    let memory = GlobalAlloc(GMEM_MOVEABLE, std::mem::size_of_val(text));
    if memory.is_null() {
        return;
    }
    let buffer = GlobalLock(memory).cast::<u16>();
    let mut transferred = false;
    if !buffer.is_null() {
        std::ptr::copy_nonoverlapping(text.as_ptr(), buffer, text.len());
        GlobalUnlock(memory);
        if OpenClipboard(window) != 0 {
            transferred =
                EmptyClipboard() != 0 && !SetClipboardData(CF_UNICODETEXT as u32, memory).is_null();
            CloseClipboard();
        }
    }
    if !transferred {
        GlobalFree(memory);
    }
}

const WRAP: u32 = DT_NOPREFIX | DT_WORDBREAK | DT_EDITCONTROL;

unsafe fn measure_text(dc: HDC, value: &[u16], mut rect: RECT) -> i32 {
    rect.right = rect.right.max(rect.left + 1);
    rect.bottom = rect.top;
    DrawTextW(dc, value.as_ptr(), -1, &mut rect, WRAP | DT_CALCRECT).max(16)
}

unsafe fn draw_text(dc: HDC, value: &str, mut rect: RECT, color: u32) -> i32 {
    let value = wide(value);
    let height = measure_text(dc, &value, rect);
    if rect.top < rect.bottom && rect.top + height > 0 {
        rect.right = rect.right.max(rect.left + 1);
        rect.bottom = rect.top + height;
        SetTextColor(dc, color);
        DrawTextW(dc, value.as_ptr(), -1, &mut rect, WRAP);
    }
    height
}

/// Shows a comment time in the computer's time zone, such as 2026-11-30 · 09:00.
fn local_time(milliseconds: i64) -> String {
    jiff::Timestamp::from_millisecond(milliseconds)
        .map(|time| {
            time.to_zoned_datetime(jiff::tz::TimeZone::system())
                .strftime("%Y-%m-%d · %H:%M")
                .to_string()
        })
        .unwrap_or_default()
}

fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}
fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn selects_wrapped_description_across_runs_and_paragraphs() {
        let mut pane = Pane::new().into_inner();
        pane.issue(&json!({
            "key": "JIRA-1",
            "summary": "Example",
            "description": [
                {"kind": "text", "runs": [
                    {"text": "Skip "},
                    {"text": "Linked", "href": "https://example.com/"},
                    {"text": " words wrap across multiple rows 😀.", "bold": true}
                ]},
                {"kind": "text", "text": "Second paragraph\nLast line"}
            ]
        }));
        let bounds = RECT {
            left: 0,
            top: 0,
            right: 145,
            bottom: 600,
        };
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            assert!(!dc.is_null());
            pane.draw(dc, bounds);
            DeleteDC(dc);
        }

        assert_eq!(pane.text_hits.len(), 2);
        let first = &pane.text_hits[0].1;
        assert!(first.first().unwrap().rect.top < first.last().unwrap().rect.top);
        let link = pane.links[0].rect;
        let start = POINT {
            x: link.left,
            y: link.top,
        };
        assert_eq!(pane.link_at(start), Some("https://example.com/"));
        let last = pane.text_hits[1].1.last().unwrap().rect;
        let end = POINT {
            x: last.right,
            y: last.top,
        };
        let anchor = pane.text_at(end, false).unwrap();
        pane.selection = Some((anchor, anchor));
        assert!(pane.extend_selection(start));
        let copied = pane.selected_text().unwrap();
        assert_eq!(
            String::from_utf16(&copied).unwrap(),
            "Linked words wrap across multiple rows 😀.\r\nSecond paragraph\r\nLast line\0"
        );
    }
}
