use std::{
    collections::HashMap,
    fmt::{Display, Formatter, Result as FmtResult},
    str::FromStr,
    sync::Arc,
};

use iced::Task;
use strum::IntoEnumIterator;

use crate::{
    app::{KeyboardNotification, Message},
    config::{Config, ConfigManager, IndicatorDisplay, Placement, QuickActionBarState},
    dbus::server::ImPanelEvent,
    layout::KLength,
    state::{ImEvent, LayoutEvent, StateExtractor, StoreEvent, ThemeEvent, WindowManagerEvent},
    window::WindowManagerMode,
};

macro_rules! on_update_event {
    ($event:ident, $config:expr, $(@$variant:ident => {$eq:expr, $set:ident $(, $message_cb:expr)?}),*$(,)? $($pat: pat => $raw_expr: expr),* $(,)?) => {
        match $event {
            $(UpdateConfigEvent::$variant(v) => {
                if $eq($config, &v) {
                    (false, None)
                } else {
                    $config.$set(v.clone());
                    #[allow(unused_mut, unused_assignments)]
                    let mut message = None;
                    $( message = Some($message_cb(v)); )?
                    (true, message)
                }
            },)*
            $($pat => $raw_expr,)*
        }
    }
}

macro_rules! config_eq {
    ($field:tt) => {
        |c: &Config, v| c.$field().eq(v)
    };
}

macro_rules! option_config_eq {
    ($field:tt) => {
        |c: &Config, v| c.$field().filter(|f| (*f).eq(v)).is_some()
    };
}

#[derive(Debug)]
pub struct ValueAndDescription<T> {
    pub value: T,
    pub desc: String,
}

impl<T> Display for ValueAndDescription<T> {
    fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
        f.write_str(&self.desc)
    }
}

impl<T> Clone for ValueAndDescription<T>
where
    T: Clone,
{
    fn clone(&self) -> Self {
        Self {
            value: self.value.clone(),
            desc: self.desc.clone(),
        }
    }
}

impl<T> PartialEq for ValueAndDescription<T>
where
    T: PartialEq,
{
    fn eq(&self, other: &Self) -> bool {
        self.value.eq(&other.value)
    }
}

pub struct StepDesc<T> {
    cur_value: fn(&dyn StateExtractor) -> T,
    step: fn(&dyn StateExtractor) -> T,
    on_increased: fn(&dyn StateExtractor, T, T) -> Option<Message>,
    on_decreased: fn(&dyn StateExtractor, T, T) -> Option<Message>,
}

impl<T> StepDesc<T> {
    pub fn cur_value(&self, state: &dyn StateExtractor) -> T {
        (self.cur_value)(state)
    }

    pub fn on_increased(&self, state: &dyn StateExtractor) -> Option<Message> {
        (self.on_increased)(state, self.cur_value(state), (self.step)(state))
    }

    pub fn on_decreased(&self, state: &dyn StateExtractor) -> Option<Message> {
        (self.on_decreased)(state, self.cur_value(state), (self.step)(state))
    }
}

pub struct RangeDesc<T> {
    init_value: fn(&dyn StateExtractor) -> T,
    min_value: fn(&dyn StateExtractor) -> T,
    max_value: fn(&dyn StateExtractor) -> T,
    step: fn(&dyn StateExtractor) -> T,
    format: fn(&dyn StateExtractor, T) -> String,
    is_enabled: fn(&dyn StateExtractor) -> bool,
    check: fn(&dyn StateExtractor, value: T) -> bool,
    on_changed: fn(String) -> Message,
}

impl<T> RangeDesc<T>
where
    T: FromStr + PartialEq + Copy,
{
    pub fn init_value(&self, state: &dyn StateExtractor) -> T {
        (self.init_value)(state)
    }

    pub fn cur_value(&self, field: &Field, state: &dyn StateExtractor) -> T {
        let init_value = (self.init_value)(state);
        if let Some((last_init_value, value)) = state.config_temp_text(field.id())
            && last_init_value
                .parse::<T>()
                .ok()
                .filter(|l| *l == init_value)
                .is_some()
        {
            return value.parse::<T>().unwrap_or(init_value);
        }
        init_value
    }

    pub fn min_value(&self, state: &dyn StateExtractor) -> T {
        (self.min_value)(state)
    }

    pub fn max_value(&self, state: &dyn StateExtractor) -> T {
        (self.max_value)(state)
    }

    pub fn step(&self, state: &dyn StateExtractor) -> T {
        (self.step)(state)
    }

    pub fn format(&self, state: &dyn StateExtractor, t: T) -> String {
        (self.format)(state, t)
    }

    pub fn is_enabled(&self, state: &dyn StateExtractor) -> bool {
        (self.is_enabled)(state)
    }

    pub fn check(&self, state: &dyn StateExtractor, value: T) -> bool {
        (self.check)(state, value)
    }

    pub fn on_changed_cb(&self) -> fn(String) -> Message {
        self.on_changed
    }
}

pub struct OwnedEnumDesc<T> {
    cur_value: fn(&dyn StateExtractor) -> Option<T>,
    variants: Vec<T>,
    is_enabled: fn(&dyn StateExtractor) -> bool,
    on_selected: fn(&dyn StateExtractor, T) -> Message,
}

impl<T> OwnedEnumDesc<T> {
    pub fn cur_value(&self, state: &dyn StateExtractor) -> Option<T> {
        (self.cur_value)(state)
    }

    pub fn variants(&self) -> &[T] {
        &self.variants
    }

    pub fn is_enabled(&self, state: &dyn StateExtractor) -> bool {
        (self.is_enabled)(state)
    }

    pub fn on_selected(&self, state: &dyn StateExtractor, selected: T) -> Message {
        (self.on_selected)(state, selected)
    }
}

pub struct EnumDesc<T> {
    cur_value: fn(&dyn StateExtractor) -> Option<&T>,
    variants: Vec<T>,
    is_enabled: fn(&dyn StateExtractor) -> bool,
    on_selected: fn(&dyn StateExtractor, T) -> Message,
}

impl<T> EnumDesc<T> {
    pub fn cur_value<'a>(&self, state: &'a dyn StateExtractor) -> Option<&'a T> {
        (self.cur_value)(state)
    }

    pub fn variants(&self) -> &[T] {
        &self.variants
    }

    pub fn is_enabled(&self, state: &dyn StateExtractor) -> bool {
        (self.is_enabled)(state)
    }

    pub fn on_selected(&self, state: &dyn StateExtractor, selected: T) -> Message {
        (self.on_selected)(state, selected)
    }
}

pub struct DynamicEnumDesc<T> {
    #[allow(clippy::type_complexity)]
    variants_and_selected:
        fn(&dyn StateExtractor) -> (Vec<ValueAndDescription<T>>, Option<ValueAndDescription<T>>),
    is_enabled: fn(&dyn StateExtractor) -> bool,
    on_selected: fn(&dyn StateExtractor, ValueAndDescription<T>) -> Message,
}

impl<T> DynamicEnumDesc<T> {
    pub fn variants_and_selected(
        &self,
        state: &dyn StateExtractor,
    ) -> (Vec<ValueAndDescription<T>>, Option<ValueAndDescription<T>>) {
        (self.variants_and_selected)(state)
    }

    pub fn is_enabled(&self, state: &dyn StateExtractor) -> bool {
        (self.is_enabled)(state)
    }

    pub fn on_selected(
        &self,
        state: &dyn StateExtractor,
        selected: ValueAndDescription<T>,
    ) -> Message {
        (self.on_selected)(state, selected)
    }
}

/// TODO Actually, this doesn't work because the keyboard ui doesn't accept input, you can't type text. How funny I am!
pub struct TextDesc {
    placeholder: fn(&Field, &dyn StateExtractor) -> Option<String>,
    init_value: fn(&dyn StateExtractor) -> Option<String>,
    is_enabled: fn(&dyn StateExtractor) -> bool,
    submit_message: fn(String) -> Message,
}

impl TextDesc {
    pub fn placeholder(&self, field: &Field, state: &dyn StateExtractor) -> Option<String> {
        (self.placeholder)(field, state)
    }

    pub fn cur_value(&self, field: &Field, state: &dyn StateExtractor) -> Option<String> {
        let init_value = (self.init_value)(state);
        if let Some((last_init_value, value)) = state.config_temp_text(field.id()) {
            if last_init_value.is_empty() && init_value.is_none() {
                return Some(value.to_string());
            }
            if init_value
                .as_ref()
                .filter(|v| *v == last_init_value)
                .is_some()
            {
                return Some(value.to_string());
            }
        }
        init_value
    }

    pub fn on_input_maybe(
        &self,
        field: &Field,
        state: &dyn StateExtractor,
    ) -> Option<Box<dyn Fn(String) -> Message>> {
        if !(self.is_enabled)(state) {
            return None;
        }

        let init_value = (self.init_value)(state).unwrap_or_default();
        let key = field.id().to_string();

        let handle = move |value| {
            Message::from(UpdateConfigEvent::ChangeTempText {
                key: key.clone(),
                init_value: init_value.clone(),
                value,
            })
        };
        Some(Box::new(handle))
    }

    pub fn on_paste_maybe(
        &self,
        field: &Field,
        state: &dyn StateExtractor,
    ) -> Option<Box<dyn Fn(String) -> Message>> {
        self.on_input_maybe(field, state)
    }

    pub fn on_submit_maybe(&self, field: &Field, state: &dyn StateExtractor) -> Option<Message> {
        if !(self.is_enabled)(state) {
            return None;
        }

        let init_value = (self.init_value)(state).unwrap_or_default();
        let key = field.id().to_string();

        Some(Message::from(UpdateConfigEvent::SubmitTempText {
            key,
            init_value,
            producer: self.submit_message,
        }))
    }
}

pub struct BoolDesc {
    cur_value: fn(&dyn StateExtractor) -> bool,
    is_enabled: fn(&dyn StateExtractor) -> bool,
    on_changed: fn(&dyn StateExtractor, bool) -> Message,
}

impl BoolDesc {
    pub fn cur_value(&self, state: &dyn StateExtractor) -> bool {
        (self.cur_value)(state)
    }

    pub fn is_enabled(&self, state: &dyn StateExtractor) -> bool {
        (self.is_enabled)(state)
    }

    pub fn on_changed(&self, state: &dyn StateExtractor, value: bool) -> Message {
        (self.on_changed)(state, value)
    }
}

pub struct MultiSelectionDesc<T> {
    variants: fn(&dyn StateExtractor) -> Vec<ValueAndDescription<T>>,
    selecteds: fn(&dyn StateExtractor) -> Vec<ValueAndDescription<T>>,
    on_changed: fn(&dyn StateExtractor, selections: &[ValueAndDescription<T>]) -> Message,
    is_enabled: fn(&dyn StateExtractor) -> bool,
}

impl<T> MultiSelectionDesc<T> {
    pub fn variants(&self, state: &dyn StateExtractor) -> Vec<ValueAndDescription<T>> {
        (self.variants)(state)
    }

    pub fn selecteds(&self, state: &dyn StateExtractor) -> Vec<ValueAndDescription<T>> {
        (self.selecteds)(state)
    }

    pub fn on_changed(
        &self,
        state: &dyn StateExtractor,
        selections: &[ValueAndDescription<T>],
    ) -> Message {
        (self.on_changed)(state, selections)
    }

    pub fn is_enabled(&self, state: &dyn StateExtractor) -> bool {
        (self.is_enabled)(state)
    }
}

pub enum FieldType {
    StepU32(StepDesc<u32>),
    RangeF32(RangeDesc<f32>),
    OwnedEnumPlacement(OwnedEnumDesc<Placement>),
    OwnedEnumIndicatorDisplay(OwnedEnumDesc<IndicatorDisplay>),
    OwnedEnumQuickActionBarState(OwnedEnumDesc<QuickActionBarState>),
    EnumString(EnumDesc<String>),
    DynamicEnumString(DynamicEnumDesc<String>),
    Text(TextDesc),
    Bool(BoolDesc),
    MultiSelectionString(MultiSelectionDesc<String>),
}

impl From<StepDesc<u32>> for FieldType {
    fn from(value: StepDesc<u32>) -> Self {
        Self::StepU32(value)
    }
}

impl From<RangeDesc<f32>> for FieldType {
    fn from(value: RangeDesc<f32>) -> Self {
        Self::RangeF32(value)
    }
}

impl From<OwnedEnumDesc<Placement>> for FieldType {
    fn from(value: OwnedEnumDesc<Placement>) -> Self {
        Self::OwnedEnumPlacement(value)
    }
}

impl From<OwnedEnumDesc<IndicatorDisplay>> for FieldType {
    fn from(value: OwnedEnumDesc<IndicatorDisplay>) -> Self {
        Self::OwnedEnumIndicatorDisplay(value)
    }
}

impl From<OwnedEnumDesc<QuickActionBarState>> for FieldType {
    fn from(value: OwnedEnumDesc<QuickActionBarState>) -> Self {
        Self::OwnedEnumQuickActionBarState(value)
    }
}

impl From<EnumDesc<String>> for FieldType {
    fn from(value: EnumDesc<String>) -> Self {
        Self::EnumString(value)
    }
}

impl From<DynamicEnumDesc<String>> for FieldType {
    fn from(value: DynamicEnumDesc<String>) -> Self {
        Self::DynamicEnumString(value)
    }
}

impl From<TextDesc> for FieldType {
    fn from(value: TextDesc) -> Self {
        Self::Text(value)
    }
}

impl From<BoolDesc> for FieldType {
    fn from(value: BoolDesc) -> Self {
        Self::Bool(value)
    }
}

impl From<MultiSelectionDesc<String>> for FieldType {
    fn from(value: MultiSelectionDesc<String>) -> Self {
        Self::MultiSelectionString(value)
    }
}

pub struct Field {
    name: &'static str,
    id: &'static str,
    typ: FieldType,
    should_display: fn(&dyn StateExtractor) -> bool,
}

impl Field {
    pub fn name(&self) -> &str {
        self.name
    }

    pub fn id(&self) -> &str {
        self.id
    }

    pub fn typ(&self) -> &FieldType {
        &self.typ
    }

    pub fn should_display(&self, state: &dyn StateExtractor) -> bool {
        (self.should_display)(state)
    }
}

pub struct ConfigState {
    config_manager: ConfigManager,
    updatable_fields: Vec<Field>,
    temp_texts: HashMap<String, (String, String)>,
}

impl ConfigState {
    pub fn new(config_manager: ConfigManager) -> Self {
        Self {
            config_manager,
            updatable_fields: vec![
                Field {
                    name: "Width",
                    id: "width",
                    typ: RangeDesc::<f32> {
                        init_value: |state| state.keyboard_window_size().width.val(),
                        min_value: |_state| 360.,
                        max_value: |state| state.screen_size().width,
                        step: |_state| 1.,
                        format: |_state, v| format!("{:.1}", v),
                        is_enabled: |_state| true,
                        check: |state, value| value >= 360. && value <= state.screen_size().width,
                        on_changed: |value| {
                            if let Ok(v) = value.parse::<f32>() {
                                Message::from(WindowManagerEvent::UpdateWidth(v.into()))
                            } else {
                                KeyboardNotification::Error(Arc::new(anyhow::anyhow!(
                                    "{value} is not a f32"
                                )))
                                .into()
                            }
                        },
                    }
                    .into(),
                    should_display: default_should_display,
                },
                Field {
                    name: "Placement",
                    id: "placement",
                    typ: OwnedEnumDesc::<Placement> {
                        cur_value: |state| Some(state.placement()),
                        variants: Placement::iter().collect(),
                        is_enabled: |state| {
                            state.window_manager_mode() == WindowManagerMode::Normal
                        },
                        on_selected: |_, p| Message::from(WindowManagerEvent::UpdatePlacement(p)),
                    }
                    .into(),
                    should_display: default_should_display,
                },
                Field {
                    name: "Indicator Display",
                    id: "indicator_display",
                    typ: OwnedEnumDesc::<IndicatorDisplay> {
                        cur_value: |state| Some(state.indicator_display()),
                        variants: IndicatorDisplay::iter().collect(),
                        is_enabled: |state| {
                            state.window_manager_mode() == WindowManagerMode::Normal
                        },
                        on_selected: |_, d| {
                            Message::from(WindowManagerEvent::UpdateIndicatorDisplay(d))
                        },
                    }
                    .into(),
                    should_display: default_should_display,
                },
                Field {
                    name: "Manual Mode",
                    id: "manual_mode",
                    typ: BoolDesc {
                        cur_value: |state| state.config().manual_mode(),
                        is_enabled: |_state| true,
                        on_changed: |_, v| Message::from(UpdateConfigEvent::ManualMode(v)),
                    }
                    .into(),
                    should_display: default_should_display,
                },
                Field {
                    name: "Manual Mode(Session)",
                    id: "session_manual_mode",
                    typ: BoolDesc {
                        cur_value: |state| state.session_manual_mode().unwrap_or(false),
                        is_enabled: |_| false,
                        on_changed: |_, _| Message::Nothing,
                    }
                    .into(),
                    should_display: |state| state.session_manual_mode().is_some(),
                },
                Field {
                    name: "Ignore Fcitx Show",
                    id: "ignore_fcitx_show",
                    typ: BoolDesc {
                        cur_value: |state| state.config().ignore_fcitx_show(),
                        is_enabled: |_state| true,
                        on_changed: |_, v| Message::from(UpdateConfigEvent::IgnoreFcitxShow(v)),
                    }
                    .into(),
                    should_display: default_should_display,
                },
                Field {
                    name: "Quick Action Bar",
                    id: "quick_action_bar_state",
                    typ: OwnedEnumDesc::<QuickActionBarState> {
                        cur_value: |state| Some(state.config().quick_action_bar_state()),
                        variants: QuickActionBarState::iter().collect(),
                        is_enabled: |_state| true,
                        on_selected: |_, s| {
                            Message::from(UpdateConfigEvent::QuickActionBarState(s))
                        },
                    }
                    .into(),
                    should_display: default_should_display,
                },
                Field {
                    name: "Custom Actions",
                    id: "custom_actions",
                    typ: MultiSelectionDesc::<String> {
                        variants: |state: &dyn StateExtractor| {
                            let mut variants: Vec<_> = state
                                .store()
                                .custom_actions()
                                .iter()
                                .map(|ca| ValueAndDescription {
                                    value: ca.name().clone(),
                                    desc: ca.name().clone(),
                                })
                                .collect();
                            variants.sort_unstable_by(|v1, v2| v1.value.cmp(&v2.value));
                            variants
                        },
                        selecteds: |state| {
                            state
                                .config()
                                .custom_actions()
                                .iter()
                                .map(|s| ValueAndDescription {
                                    value: s.clone(),
                                    desc: s.clone(),
                                })
                                .collect()
                        },
                        on_changed: |_state, selections| {
                            let custom_actions =
                                selections.iter().map(|v| v.value.clone()).collect();
                            Message::from(UpdateConfigEvent::CustomActions(Arc::new(
                                custom_actions,
                            )))
                        },
                        is_enabled: |_state| true,
                    }
                    .into(),
                    should_display: default_should_display,
                },
                Field {
                    name: "Dark Theme",
                    id: "dark_theme",
                    typ: DynamicEnumDesc::<String> {
                        variants_and_selected: |state| {
                            let mut theme_names = vec![];
                            for theme_name in state.theme_names() {
                                if theme_name != "Auto" {
                                    theme_names.push(ValueAndDescription {
                                        value: theme_name.clone(),
                                        desc: theme_name.clone(),
                                    });
                                }
                            }
                            (
                                theme_names,
                                state
                                    .config()
                                    .dark_theme()
                                    .map(|theme_name| ValueAndDescription {
                                        value: theme_name.clone(),
                                        desc: theme_name.clone(),
                                    }),
                            )
                        },
                        is_enabled: |_| true,
                        on_selected: |_, d| Message::from(UpdateConfigEvent::DarkTheme(d.value)),
                    }
                    .into(),
                    should_display: default_should_display,
                },
                Field {
                    name: "Light Theme",
                    id: "light_theme",
                    typ: DynamicEnumDesc::<String> {
                        variants_and_selected: |state| {
                            let mut theme_names = vec![];
                            for theme_name in state.theme_names() {
                                if theme_name != "Auto" {
                                    theme_names.push(ValueAndDescription {
                                        value: theme_name.clone(),
                                        desc: theme_name.clone(),
                                    });
                                }
                            }
                            (
                                theme_names,
                                state.config().light_theme().map(|theme_name| {
                                    ValueAndDescription {
                                        value: theme_name.clone(),
                                        desc: theme_name.clone(),
                                    }
                                }),
                            )
                        },
                        is_enabled: |_| true,
                        on_selected: |_, d| Message::from(UpdateConfigEvent::LightTheme(d.value)),
                    }
                    .into(),
                    should_display: default_should_display,
                },
                Field {
                    name: "Transparent",
                    id: "transparent",
                    typ: BoolDesc {
                        cur_value: |state| state.config().transparent(),
                        is_enabled: |_state| true,
                        on_changed: |_, v| Message::from(UpdateConfigEvent::Transparent(v)),
                    }
                    .into(),
                    should_display: default_should_display,
                },
                Field {
                    name: "Primary Alpha",
                    id: "transparent_primary_alpha",
                    typ: RangeDesc::<f32> {
                        init_value: |state| state.config().transparent_primary_alpha(),
                        min_value: |_state| 0.1,
                        max_value: |_state| 1.0,
                        step: |_state| 0.05,
                        format: |_state, v| format!("{:.2}", v),
                        is_enabled: |state| state.config().transparent(),
                        check: |_state, value| (0.1..=1.0).contains(&value),
                        on_changed: |value| {
                            if let Ok(v) = value.parse::<f32>() {
                                Message::from(UpdateConfigEvent::TransparentPrimaryAlpha(v))
                            } else {
                                KeyboardNotification::Error(Arc::new(anyhow::anyhow!(
                                    "{value} is not a f32"
                                )))
                                .into()
                            }
                        },
                    }
                    .into(),
                    should_display: |state| state.config().transparent(),
                },
                Field {
                    name: "Secondary Alpha",
                    id: "transparent_secondary_alpha",
                    typ: RangeDesc::<f32> {
                        init_value: |state| state.config().transparent_secondary_alpha(),
                        min_value: |_state| 0.1,
                        max_value: |_state| 1.0,
                        step: |_state| 0.05,
                        format: |_state, v| format!("{:.2}", v),
                        is_enabled: |state| state.config().transparent(),
                        check: |_state, value| (0.1..=1.0).contains(&value),
                        on_changed: |value| {
                            if let Ok(v) = value.parse::<f32>() {
                                Message::from(UpdateConfigEvent::TransparentSecondaryAlpha(v))
                            } else {
                                KeyboardNotification::Error(Arc::new(anyhow::anyhow!(
                                    "{value} is not a f32"
                                )))
                                .into()
                            }
                        },
                    }
                    .into(),
                    should_display: |state| state.config().transparent(),
                },
                Field {
                    name: "Default Landscape Layout",
                    id: "default_landscape_layout",
                    typ: DynamicEnumDesc::<String> {
                        variants_and_selected: |state| layout_variants_and_selected(state, true),
                        is_enabled: |_| true,
                        on_selected: |_, d| {
                            if d.value == "builtin" {
                                Message::from(UpdateConfigEvent::DefaultLandscapeLayout(
                                    "".to_string(),
                                ))
                            } else {
                                Message::from(UpdateConfigEvent::DefaultLandscapeLayout(d.value))
                            }
                        },
                    }
                    .into(),
                    should_display: default_should_display,
                },
                Field {
                    name: "Default Portrait Layout",
                    id: "default_portrait_layout",
                    typ: DynamicEnumDesc::<String> {
                        variants_and_selected: |state| layout_variants_and_selected(state, false),
                        is_enabled: |_| true,
                        on_selected: |_, d| {
                            if d.value == "builtin" {
                                Message::from(UpdateConfigEvent::DefaultPortraitLayout(
                                    "".to_string(),
                                ))
                            } else {
                                Message::from(UpdateConfigEvent::DefaultPortraitLayout(d.value))
                            }
                        },
                    }
                    .into(),
                    should_display: default_should_display,
                },
                preferred_output_name_field(),
                preferred_output_name_custom_field(),
            ],
            temp_texts: Default::default(),
        }
    }

    pub fn config(&self) -> &Config {
        self.config_manager.as_ref()
    }

    pub fn updatable_fields(&self) -> &[Field] {
        &self.updatable_fields
    }

    pub fn refresh(&mut self) {
        // clear temp values if needed
        self.temp_texts.clear();
    }

    pub fn temp_text(&self, key: &str) -> Option<(&str, &str)> {
        self.temp_texts
            .get(key)
            .map(|(init_value, value)| (init_value.as_str(), value.as_str()))
    }

    pub fn on_update_event(&mut self, event: UpdateConfigEvent) -> Task<Message> {
        let config = self.config_manager.as_mut();
        let (updated, message) = on_update_event!(
            event,
            config,
            @LandscapeWidth => {
                config_eq!(landscape_width),
                set_landscape_width,
                |_| Message::from(ImEvent::ResetCandidateCursor)
            },
            @PortraitWidth => {
                config_eq!(portrait_width),
                set_portrait_width,
                |_| Message::from(ImEvent::ResetCandidateCursor)
            },
            @Placement => {config_eq!(placement), set_placement},
            @IndicatorDisplay => {config_eq!(indicator_display), set_indicator_display},
            @Theme => {
                config_eq!(theme),
                set_theme,
                |_| Message::from(ThemeEvent::Updated)
            },
            @DarkTheme => {option_config_eq!(dark_theme), set_dark_theme},
            @LightTheme => {option_config_eq!(light_theme), set_light_theme},
            @PreferredOutputName => {
                option_config_eq!(preferred_output_name),
                set_preferred_output_name,
                |v| Message::from(WindowManagerEvent::UpdatePreferredOutputName(v))
            },
            @ManualMode => {
                config_eq!(manual_mode),
                set_manual_mode,
                |v| Message::from(ImPanelEvent::UpdateManualMode(v))
            },
            @IgnoreFcitxShow => {
                config_eq!(ignore_fcitx_show),
                set_ignore_fcitx_show,
                |_v| Message::Nothing
            },
            @QuickActionBarState => {
                config_eq!(quick_action_bar_state),
                set_quick_action_bar_state,
                |v| Message::from(LayoutEvent::UpdateQuickActionBarState(v))
            },
            @CustomActions => {
                |c: &Config, v: &Arc<Vec<String>>| c.custom_actions() == v.as_ref(),
                set_custom_actions,
                |v| Message::from(StoreEvent::UpdateCustomActions(v))
            },
            @Transparent => {
                config_eq!(transparent),
                set_transparent,
                |_| Message::Nothing
            },
            @TransparentPrimaryAlpha => {
                config_eq!(transparent_primary_alpha),
                set_transparent_primary_alpha,
                |_| Message::Nothing
            },
            @TransparentSecondaryAlpha => {
                config_eq!(transparent_secondary_alpha),
                set_transparent_secondary_alpha,
                |_| Message::Nothing
            },
            @DefaultLandscapeLayout => {
                config_eq!(default_landscape_layout),
                set_default_landscape_layout,
                |_| Message::from(LayoutEvent::SyncLayout(true))
            },
            @DefaultPortraitLayout => {
                config_eq!(default_portrait_layout),
                set_default_portrait_layout,
                |_| Message::from(LayoutEvent::SyncLayout(true))
            },
            UpdateConfigEvent::ChangeTempText {key, init_value, value} => {
                tracing::error!("Update temp_text[{key}] to {value}, init value[{init_value}]");
                self.temp_texts.insert(key, (init_value, value));
                (false, None)
            },
            UpdateConfigEvent::SubmitTempText {key, init_value, producer} => {
                let mut message = None;
                if let Some((last_init_value, value)) = self.temp_texts.remove(&key) {
                    // update only if init_value is the same
                    if last_init_value == init_value && value != init_value {
                        message = Some(producer(value))
                    }
                };
                (false, message)
            },
        );
        if updated {
            self.config_manager.try_write();
        }
        message.map(Task::done).unwrap_or_else(Message::nothing)
    }
}

fn default_should_display(_state: &dyn StateExtractor) -> bool {
    true
}

fn preferred_output_name_field() -> Field {
    Field {
        name: "Preferred Output",
        id: "preferred_output_name",
        typ: DynamicEnumDesc::<String> {
            variants_and_selected: |state| {
                let outputs = state.outputs();
                let mut variants = Vec::with_capacity(outputs.len());
                let mut selected = None;
                let preferred_output_name = state.config().preferred_output_name();

                for (name, description) in outputs {
                    if preferred_output_name.filter(|n| **n == name).is_some() {
                        selected = Some(output_name(name.clone(), description.clone()));
                    }
                    variants.push(output_name(name, description));
                }
                if selected.is_none()
                    && let Some(name) = preferred_output_name
                {
                    selected = Some(ValueAndDescription {
                        value: name.clone(),
                        desc: format!("{name} (Not Connected)"),
                    })
                }
                (variants, selected)
            },
            is_enabled: |_| true,
            on_selected: |_, d| Message::from(UpdateConfigEvent::PreferredOutputName(d.value)),
        }
        .into(),
        should_display: default_should_display,
    }
}

fn preferred_output_name_custom_field() -> Field {
    Field {
        name: "Preferred Output(Custom)",
        id: "preferred_output_name",
        typ: TextDesc {
            placeholder: |_, _| Some("The name of the preferred output, like: DP-1".to_string()),
            is_enabled: |_| true,
            init_value: |state| state.config().preferred_output_name().cloned(),
            submit_message: |s| UpdateConfigEvent::PreferredOutputName(s).into(),
        }
        .into(),
        should_display: default_should_display,
    }
}

fn output_name(name: String, description: String) -> ValueAndDescription<String> {
    if description.is_empty() {
        ValueAndDescription {
            value: name.clone(),
            desc: name,
        }
    } else {
        ValueAndDescription {
            value: name.clone(),
            desc: format!("{name} ({description})"),
        }
    }
}

fn layout_variants_and_selected(
    state: &dyn StateExtractor,
    landscape: bool,
) -> (
    Vec<ValueAndDescription<String>>,
    Option<ValueAndDescription<String>>,
) {
    let mut layout_names = vec![];
    layout_names.push(ValueAndDescription {
        value: "builtin".to_string(),
        desc: "builtin".to_string(),
    });
    for name in state.store().layout_names() {
        if name != "builtin" {
            layout_names.push(ValueAndDescription {
                value: name.clone(),
                desc: name.clone(),
            });
        }
    }
    let selected = if landscape {
        state.config().default_landscape_layout()
    } else {
        state.config().default_portrait_layout()
    };
    let selected = if selected.is_empty() {
        ValueAndDescription {
            value: "builtin".to_string(),
            desc: "builtin".to_string(),
        }
    } else {
        ValueAndDescription {
            value: selected.clone(),
            desc: selected.clone(),
        }
    };
    (layout_names, Some(selected))
}

#[derive(Clone, Debug)]
pub enum UpdateConfigEvent {
    LandscapeWidth(KLength),
    PortraitWidth(KLength),
    Placement(Placement),
    IndicatorDisplay(IndicatorDisplay),
    Theme(String),
    DarkTheme(String),
    LightTheme(String),
    PreferredOutputName(String),
    ChangeTempText {
        key: String,
        init_value: String,
        value: String,
    },
    SubmitTempText {
        key: String,
        init_value: String,
        producer: fn(String) -> Message,
    },
    ManualMode(bool),
    IgnoreFcitxShow(bool),
    QuickActionBarState(QuickActionBarState),
    CustomActions(Arc<Vec<String>>),
    Transparent(bool),
    TransparentPrimaryAlpha(f32),
    TransparentSecondaryAlpha(f32),
    DefaultLandscapeLayout(String),
    DefaultPortraitLayout(String),
}

impl From<UpdateConfigEvent> for Message {
    fn from(value: UpdateConfigEvent) -> Self {
        Self::UpdateConfigEvent(value)
    }
}
