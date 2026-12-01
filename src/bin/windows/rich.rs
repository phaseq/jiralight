use serde_json::Value;
use std::mem::{size_of, zeroed};
use std::ops::Range;
use std::ptr::null_mut;
use std::rc::Rc;
use windows_sys::Win32::Foundation::{RECT, SIZE};
use windows_sys::Win32::Graphics::Gdi::*;

use super::wide;

pub(super) const BOLD: usize = 1;
const ITALIC: usize = 2;
const CODE: usize = 4;
const STRIKE: usize = 8;
pub(super) const TITLE: usize = 16;
const UNDERLINE: usize = 32;

pub(super) struct Fonts {
    base: HFONT,
    template: LOGFONTW,
    variants: [HFONT; 64],
}

impl Fonts {
    pub unsafe fn new(base: HFONT) -> Self {
        let mut template: LOGFONTW = zeroed();
        GetObjectW(
            base,
            size_of::<LOGFONTW>() as i32,
            (&mut template as *mut LOGFONTW).cast(),
        );
        Self {
            base,
            template,
            variants: [null_mut(); 64],
        }
    }

    pub unsafe fn get(&mut self, style: usize) -> HFONT {
        if style == 0 {
            return self.base;
        }
        let font = &mut self.variants[style];
        if font.is_null() {
            let mut attributes = self.template;
            if style & BOLD != 0 {
                attributes.lfWeight = FW_SEMIBOLD as i32;
            }
            if style & ITALIC != 0 {
                attributes.lfItalic = 1;
            }
            if style & STRIKE != 0 {
                attributes.lfStrikeOut = 1;
            }
            if style & UNDERLINE != 0 {
                attributes.lfUnderline = 1;
            }
            if style & TITLE != 0 {
                attributes.lfHeight = -20;
            }
            if style & CODE != 0 {
                attributes.lfFaceName.fill(0);
                let face = wide("Consolas");
                attributes.lfFaceName[..face.len()].copy_from_slice(&face);
            }
            *font = CreateFontIndirectW(&attributes);
        }
        if font.is_null() {
            self.base
        } else {
            *font
        }
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        for font in &self.variants {
            if !font.is_null() {
                unsafe {
                    DeleteObject(*font);
                }
            }
        }
    }
}

pub(super) struct LinkHit {
    pub rect: RECT,
    pub target: Rc<str>,
}

pub(super) struct TextHit {
    pub rect: RECT,
    pub start: usize,
    // UTF-16 offsets and their horizontal positions, relative to this span.
    stops: Vec<(usize, i32)>,
}

impl TextHit {
    pub fn offset_at(&self, x: i32) -> usize {
        let x = x - self.rect.left;
        let index = self
            .stops
            .windows(2)
            .take_while(|pair| x * 2 >= pair[0].1 + pair[1].1)
            .count();
        self.start + self.stops[index].0
    }

    fn x_at(&self, offset: usize) -> i32 {
        let offset = offset - self.start;
        let index = self.stops.partition_point(|stop| stop.0 < offset);
        (self.rect.left + self.stops[index].1).min(self.rect.right)
    }
}

pub(super) struct Paragraph {
    style: Style,
    runs: Vec<Run>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Style {
    Plain,
    Heading,
    Code,
    Quote,
    Table,
}

struct Run {
    text: Vec<u16>,
    href: Option<Rc<str>>,
    font: usize,
}

struct Span {
    run: usize,
    range: Range<usize>,
    offset: usize,
    left: i32,
    top: i32,
    width: i32,
}

impl Paragraph {
    pub fn from_block(value: &Value) -> Self {
        let style = match value["style"].as_str() {
            Some("heading") => Style::Heading,
            Some("code") => Style::Code,
            Some("quote") => Style::Quote,
            Some("table_row") => Style::Table,
            _ => Style::Plain,
        };
        let mut runs: Vec<_> = value["runs"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|run| {
                let mut font = if style == Style::Heading || run["bold"] == true {
                    BOLD
                } else {
                    0
                };
                if run["italic"] == true {
                    font |= ITALIC;
                }
                if run["strike"] == true {
                    font |= STRIKE;
                }
                if style == Style::Code || run["code"] == true {
                    font |= CODE;
                }
                let href = run["href"].as_str().map(Rc::from);
                if href.is_some() {
                    font |= UNDERLINE;
                }
                Run {
                    text: encoded(run["text"].as_str().unwrap_or_default()),
                    href,
                    font,
                }
            })
            .collect();
        if runs.is_empty() {
            runs.push(Run {
                text: encoded(value["text"].as_str().unwrap_or_default()),
                href: None,
                font: match style {
                    Style::Heading => BOLD,
                    Style::Code => CODE,
                    _ => 0,
                },
            });
        }
        Self { style, runs }
    }

    pub fn text(&self) -> impl Iterator<Item = u16> + '_ {
        self.runs.iter().flat_map(|run| run.text.iter().copied())
    }

    pub unsafe fn draw(
        &self,
        dc: HDC,
        panel: RECT,
        fonts: &mut Fonts,
        links: &mut Vec<LinkHit>,
        hits: &mut Vec<TextHit>,
        selection: Range<usize>,
    ) -> i32 {
        const ROW: i32 = 19;
        let inset = if self.style == Style::Code || self.style == Style::Quote {
            9
        } else {
            0
        };
        let left = panel.left + inset;
        let right = (panel.right - inset).max(left + 1);
        let mut y = panel.top + inset;
        let mut x = left;
        let mut spans = Vec::new();
        let mut offset = 0;
        for (index, run) in self.runs.iter().enumerate() {
            SelectObject(dc, fonts.get(run.font));
            let mut start = 0;
            while start < run.text.len() {
                let current = run.text[start];
                if current == u16::from(b'\n') {
                    x = left;
                    y += ROW;
                    start += 1;
                    continue;
                }
                let space = current == u16::from(b' ');
                let remaining = &run.text[start..];
                let end = start
                    + remaining
                        .iter()
                        .take_while(|&&word| {
                            word != u16::from(b'\n') && (word == u16::from(b' ')) == space
                        })
                        .count();
                while start < end {
                    let token = &run.text[start..end];
                    let token_width = text_width(dc, token);
                    if x > left && x + token_width > right {
                        x = left;
                        y += ROW;
                        if space && self.style != Style::Code {
                            start = end;
                            continue;
                        }
                    }
                    let length = if token_width <= right - x {
                        token.len()
                    } else {
                        fitting(dc, token, right - x)
                    };
                    let selected = &token[..length];
                    let width = text_width(dc, selected).min(right - x).max(1);
                    if y + ROW > 0 && y < panel.bottom {
                        spans.push(Span {
                            run: index,
                            range: start..start + length,
                            offset: offset + start,
                            left: x,
                            top: y,
                            width,
                        });
                    }
                    x += width;
                    start += length;
                    if start < end {
                        x = left;
                        y += ROW;
                    }
                }
            }
            offset += run.text.len();
        }
        let bottom = y + ROW + inset;
        if bottom > 0 && panel.top < panel.bottom {
            let band = RECT { bottom, ..panel };
            if self.style == Style::Code || self.style == Style::Table {
                FillRect(dc, &band, GetSysColorBrush(COLOR_BTNFACE));
            } else if self.style == Style::Quote {
                let rule = RECT {
                    right: panel.left + 2,
                    ..band
                };
                FillRect(dc, &rule, GetSysColorBrush(COLOR_3DSHADOW));
            }

            for span in spans {
                let run = &self.runs[span.run];
                let words = &run.text[span.range];
                SelectObject(dc, fonts.get(run.font));
                let color = if run.href.is_some() {
                    COLOR_HOTLIGHT
                } else {
                    COLOR_WINDOWTEXT
                };
                SetTextColor(dc, GetSysColor(color));
                TextOutW(dc, span.left, span.top, words.as_ptr(), words.len() as i32);
                let rect = RECT {
                    left: span.left,
                    top: span.top,
                    right: span.left + span.width,
                    bottom: span.top + ROW,
                };
                let mut advances = vec![0; words.len()];
                let mut fit = 0;
                GetTextExtentExPointW(
                    dc,
                    words.as_ptr(),
                    words.len() as i32,
                    i32::MAX,
                    &mut fit,
                    advances.as_mut_ptr(),
                    &mut SIZE::default(),
                );
                let hit = TextHit {
                    rect,
                    start: span.offset,
                    stops: std::iter::once((0, 0))
                        .chain(advances.into_iter().enumerate().filter_map(|(index, x)| {
                            let next = words.get(index + 1);
                            // Never place a selection boundary inside a surrogate pair.
                            (!next.is_some_and(|unit| (0xDC00..=0xDFFF).contains(unit)))
                                .then_some((index + 1, x))
                        }))
                        .collect(),
                };
                let start = selection.start.max(span.offset);
                let end = selection.end.min(span.offset + words.len());
                if start < end {
                    let highlight = RECT {
                        left: hit.x_at(start),
                        right: hit.x_at(end),
                        ..rect
                    };
                    SetBkColor(dc, GetSysColor(COLOR_HIGHLIGHT));
                    SetTextColor(dc, GetSysColor(COLOR_HIGHLIGHTTEXT));
                    ExtTextOutW(
                        dc,
                        span.left,
                        span.top,
                        ETO_CLIPPED | ETO_OPAQUE,
                        &highlight,
                        words.as_ptr(),
                        words.len() as u32,
                        null_mut(),
                    );
                }
                hits.push(hit);
                if let Some(target) = &run.href {
                    links.push(LinkHit {
                        rect,
                        target: Rc::clone(target),
                    });
                }
            }
        }
        bottom - panel.top
    }
}

fn encoded(text: &str) -> Vec<u16> {
    text.replace('\r', "")
        .replace('\t', "    ")
        .encode_utf16()
        .collect()
}

unsafe fn text_width(dc: HDC, units: &[u16]) -> i32 {
    let mut size = SIZE::default();
    GetTextExtentPoint32W(dc, units.as_ptr(), units.len() as i32, &mut size);
    size.cx
}

unsafe fn fitting(dc: HDC, units: &[u16], width: i32) -> usize {
    let mut fit = 0;
    let mut size = SIZE::default();
    GetTextExtentExPointW(
        dc,
        units.as_ptr(),
        units.len() as i32,
        width,
        &mut fit,
        null_mut(),
        &mut size,
    );
    let mut count = (fit.max(0) as usize).min(units.len());
    if count > 0 && count < units.len() && (0xD800..=0xDBFF).contains(&units[count - 1]) {
        count -= 1;
    }
    if count > 0 {
        return count;
    }
    if units.len() > 1 && (0xD800..=0xDBFF).contains(&units[0]) {
        2
    } else {
        1
    }
}
