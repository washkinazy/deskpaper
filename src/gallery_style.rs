use iced::{
    Border, Color, Shadow, Theme, Vector, color,
    theme::Palette,
    widget::{button, container, overlay::menu, pick_list, slider, text_input},
};

const PAGE: Color = color!(0x242933);
const SURFACE: Color = color!(0x2e3440);
const CARD: Color = color!(0x353d4c);
const TONAL: Color = color!(0x3b4252);
const HOVER: Color = color!(0x434c5e);
const OUTLINE: Color = color!(0x4c566a);
const SELECTED: Color = color!(0x364d5b);
const ACCENT: Color = color!(0x88c0d0);
const ACCENT_HOVER: Color = color!(0xa0ceda);
const ACCENT_PRESSED: Color = color!(0x79acbc);
const ON_ACCENT: Color = color!(0x172832);
const DISABLED: Color = color!(0x8893a7);
const TEXT: Color = color!(0xeceff4);

pub const SECONDARY: Color = color!(0xd8dee9);
pub const ERROR: Color = color!(0xf1a6ad);

pub fn theme() -> Theme {
    Theme::custom(
        "Veil Nord",
        Palette {
            background: PAGE,
            text: TEXT,
            primary: ACCENT,
            success: color!(0xa3be8c),
            warning: color!(0xebcb8b),
            danger: color!(0xbf616a),
        },
    )
}

fn border(color: Color, width: f32, radius: f32) -> Border {
    Border {
        color,
        width,
        radius: radius.into(),
    }
}

pub fn section(_: &Theme) -> container::Style {
    container::Style::default()
        .background(SURFACE)
        .border(border(OUTLINE, 1.0, 16.0))
}

pub fn inset(_: &Theme) -> container::Style {
    container::Style::default()
        .background(PAGE)
        .border(border(OUTLINE, 1.0, 12.0))
}

pub fn primary(_: &Theme, status: button::Status) -> button::Style {
    let (background, text_color) = match status {
        button::Status::Active => (ACCENT, ON_ACCENT),
        button::Status::Hovered => (ACCENT_HOVER, ON_ACCENT),
        button::Status::Pressed => (ACCENT_PRESSED, ON_ACCENT),
        button::Status::Disabled => (TONAL, DISABLED),
    };
    control(background, text_color)
}

pub fn tonal(_: &Theme, status: button::Status) -> button::Style {
    let (background, text_color) = match status {
        button::Status::Active => (TONAL, TEXT),
        button::Status::Hovered => (HOVER, TEXT),
        button::Status::Pressed => (OUTLINE, TEXT),
        button::Status::Disabled => (SURFACE, DISABLED),
    };
    control(background, text_color)
}

pub fn quiet(_: &Theme, status: button::Status) -> button::Style {
    let (background, text_color) = match status {
        button::Status::Active => (Color::TRANSPARENT, SECONDARY),
        button::Status::Hovered => (TONAL, TEXT),
        button::Status::Pressed => (HOVER, TEXT),
        button::Status::Disabled => (Color::TRANSPARENT, DISABLED),
    };
    control(background, text_color)
}

fn control(background: Color, text_color: Color) -> button::Style {
    button::Style {
        background: Some(background.into()),
        text_color,
        border: border(Color::TRANSPARENT, 0.0, 20.0),
        ..button::Style::default()
    }
}

pub fn thumbnail(selected: bool, status: button::Status) -> button::Style {
    let (background, outline, width) = if selected {
        (SELECTED, ACCENT, 2.0)
    } else {
        match status {
            button::Status::Active | button::Status::Disabled => (CARD, OUTLINE, 1.0),
            button::Status::Hovered => (TONAL, SECONDARY, 1.0),
            button::Status::Pressed => (HOVER, ACCENT, 1.0),
        }
    };
    button::Style {
        background: Some(background.into()),
        text_color: if selected { ACCENT } else { TEXT },
        border: border(outline, width, 16.0),
        ..button::Style::default()
    }
}

pub fn input(_: &Theme, status: text_input::Status) -> text_input::Style {
    let (outline, width) = match status {
        text_input::Status::Focused { .. } => (ACCENT, 2.0),
        text_input::Status::Hovered => (SECONDARY, 1.0),
        _ => (OUTLINE, 1.0),
    };
    text_input::Style {
        background: PAGE.into(),
        border: border(outline, width, 12.0),
        icon: SECONDARY,
        placeholder: SECONDARY,
        value: if status == text_input::Status::Disabled {
            DISABLED
        } else {
            TEXT
        },
        selection: SELECTED,
    }
}

pub fn select(_: &Theme, status: pick_list::Status) -> pick_list::Style {
    let (outline, width) = match status {
        pick_list::Status::Opened { .. } => (ACCENT, 2.0),
        pick_list::Status::Hovered => (SECONDARY, 1.0),
        pick_list::Status::Active => (OUTLINE, 1.0),
    };
    pick_list::Style {
        text_color: TEXT,
        placeholder_color: SECONDARY,
        handle_color: SECONDARY,
        background: PAGE.into(),
        border: border(outline, width, 12.0),
    }
}

pub fn choices(_: &Theme) -> menu::Style {
    menu::Style {
        background: TONAL.into(),
        border: border(OUTLINE, 1.0, 12.0),
        text_color: TEXT,
        selected_text_color: TEXT,
        selected_background: SELECTED.into(),
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.25),
            offset: Vector::new(0.0, 4.0),
            blur_radius: 12.0,
        },
    }
}

pub fn channel(_: &Theme, status: slider::Status) -> slider::Style {
    let handle = match status {
        slider::Status::Active => ACCENT,
        slider::Status::Hovered => ACCENT_HOVER,
        slider::Status::Dragged => ACCENT_PRESSED,
    };
    slider::Style {
        rail: slider::Rail {
            backgrounds: (ACCENT.into(), OUTLINE.into()),
            width: 4.0,
            border: border(Color::TRANSPARENT, 0.0, 2.0),
        },
        handle: slider::Handle {
            shape: slider::HandleShape::Circle { radius: 6.0 },
            background: handle.into(),
            border_width: 0.0,
            border_color: Color::TRANSPARENT,
        },
    }
}
