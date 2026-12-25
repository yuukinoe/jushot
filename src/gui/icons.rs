//! Line icons drawn for jushot. GPUI uses only their alpha and paints them in
//! the element's text color.
use gpui::{prelude::*, px, svg, Hsla, Svg};

pub fn icon(name: &'static str, size: f32, color: impl Into<Hsla>) -> Svg {
    svg().path(name).size(px(size)).flex_none().text_color(color)
}

pub struct Icons;

impl gpui::AssetSource for Icons {
    fn load(&self, path: &str) -> gpui::Result<Option<std::borrow::Cow<'static, [u8]>>> {
        Ok(shapes(path).map(|shapes| format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">{shapes}</svg>"##
        ).into_bytes().into()))
    }
    fn list(&self, _: &str) -> gpui::Result<Vec<gpui::SharedString>> { Ok(Vec::new()) }
}

fn shapes(name: &str) -> Option<&'static str> {
    Some(match name {
        "region" => r#"<path d="M4 8V4h4M16 4h4v4M20 16v4h-4M8 20H4v-4"/><path d="M12 9v6M9 12h6"/>"#,
        "monitor" => r#"<rect x="3" y="4" width="18" height="12" rx="1.5"/><path d="M9 20h6M12 16v4"/>"#,
        "pencil" => r#"<path d="M4 20l1-4L16.5 4.5l3 3L8 19z"/><path d="M14 7l3 3"/>"#,
        "scroll" => r#"<rect x="5" y="3" width="14" height="18" rx="1.5"/><path d="M12 7v9M9 13l3 3 3-3"/>"#,
        "text" => r#"<path d="M4 7V4h3M17 4h3v3M20 17v3h-3M7 20H4v-3"/><path d="M8.5 9h7M12 9v7"/>"#,
        "pin" => r#"<path d="M9 3h6l-1 6 3 4H7l3-4z"/><path d="M12 13v8"/>"#,
        "record" => r##"<circle cx="12" cy="12" r="8.5"/><circle cx="12" cy="12" r="3.5" fill="#000"/>"##,
        "pipette" => r#"<path d="M13 7l4 4M14.5 5.5a2.5 2.5 0 0 1 4 4L16 12l-4-4z"/><path d="M12.5 8.5L5 16v3h3l7.5-7.5"/>"#,
        "compare" => r#"<rect x="3" y="5" width="18" height="14" rx="1.5"/><path d="M12 3v18"/>"#,
        "folder" => r#"<path d="M3 6.5A1.5 1.5 0 0 1 4.5 5H9l2 2.5h8.5A1.5 1.5 0 0 1 21 9v8.5a1.5 1.5 0 0 1-1.5 1.5h-15A1.5 1.5 0 0 1 3 17.5z"/>"#,
        "history" => r#"<rect x="3.5" y="3.5" width="7" height="7" rx="1"/><rect x="13.5" y="3.5" width="7" height="7" rx="1"/><rect x="3.5" y="13.5" width="7" height="7" rx="1"/><rect x="13.5" y="13.5" width="7" height="7" rx="1"/>"#,
        "settings" => r#"<path d="M4 7h9M17 7h3M4 17h3M11 17h9"/><circle cx="15" cy="7" r="2"/><circle cx="9" cy="17" r="2"/>"#,
        "search" => r#"<circle cx="10.5" cy="10.5" r="6"/><path d="M15 15l5 5"/>"#,
        "video" => r#"<rect x="3" y="6" width="12" height="12" rx="1.5"/><path d="M15 11l6-3.5v9L15 13"/>"#,
        "close" => r#"<path d="M6 6l12 12M18 6L6 18"/>"#,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::launch::Tool;

    #[test]
    fn every_tool_has_an_icon() {
        for tool in Tool::CAPTURE.into_iter().chain([Tool::ColorPicker]) {
            assert!(shapes(tool.icon()).is_some(), "{tool:?}");
        }
    }
}
