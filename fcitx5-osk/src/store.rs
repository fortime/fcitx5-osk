use core::hash::Hash;
use std::{borrow::Cow, collections::HashMap, env, fmt::Display, path::PathBuf, rc::Rc};

use crate::{
    config::Config,
    custom_action::CustomAction,
    font,
    key_set::{Key, KeySet},
    layout::{KeyAreaLayout, KeyId},
    theme::Theme,
};

use anyhow::Result;
use figment::{
    Figment,
    providers::{Format, Toml},
};
use iced::{Font, Theme as IcedTheme};
use serde::Deserialize;

mod default_value;

const BUILTIN_ICED_THEMES: [&str; 4] = ["Light", "Dark", "Tokyo Night Storm", "Tokyo Night Light"];

pub(crate) trait IdAndConfigPath {
    type IdType;

    fn id(&self) -> &Self::IdType;

    fn path(&self) -> Option<&PathBuf>;

    fn set_path<T: Into<PathBuf>>(&mut self, path: T);
}

pub struct Store {
    theme_names: Vec<String>,
    themes: HashMap<String, IcedTheme>,
    builtin_key_area_layouts: (Rc<KeyAreaLayout>, Rc<KeyAreaLayout>),
    default_key_area_layouts: (Rc<KeyAreaLayout>, Rc<KeyAreaLayout>),
    layout_names: Vec<String>,
    key_area_layouts: HashMap<String, Rc<KeyAreaLayout>>,
    builtin_key_set: Rc<KeySet>,
    key_sets: HashMap<String, Rc<KeySet>>,
    custom_actions: HashMap<String, Rc<CustomAction>>,
    im_layout_mapping: HashMap<String, HashMap<String, String>>,
    im_font_mapping: HashMap<String, Font>,
}

impl Store {
    pub fn new() -> Self {
        let themes: HashMap<String, IcedTheme> = IcedTheme::ALL
            .iter()
            .filter(|t| BUILTIN_ICED_THEMES.iter().any(|bt| bt == &t.to_string()))
            .map(|t| (t.to_string(), t.clone()))
            .collect();
        let mut theme_names = themes.values().map(|t| t.to_string()).collect::<Vec<_>>();
        theme_names.sort_unstable();
        theme_names.insert(0, "Auto".to_string());
        let builtin_landscape_key_area_layout = Rc::new(
            init_default::<KeyAreaLayout>(default_value::DEFAULT_LANDSCAPE_KEY_AREA_LAYOUT_TOML)
                .expect("Unable to load builtin_landscape_key_area_layout"),
        );
        let builtin_portrait_key_area_layout = Rc::new(
            init_default::<KeyAreaLayout>(default_value::DEFAULT_PORTRAIT_KEY_AREA_LAYOUT_TOML)
                .expect("Unable to load builtin_portrait_key_area_layout"),
        );
        let builtin_key_set = Rc::new(
            init_default(default_value::DEFAULT_KEY_SET_TOML)
                .expect("Unable to load builtin_key_set"),
        );
        Self {
            theme_names,
            themes,
            builtin_key_area_layouts: (
                builtin_landscape_key_area_layout.clone(),
                builtin_portrait_key_area_layout.clone(),
            ),
            default_key_area_layouts: (
                builtin_landscape_key_area_layout,
                builtin_portrait_key_area_layout,
            ),
            layout_names: Default::default(),
            key_area_layouts: Default::default(),
            builtin_key_set,
            key_sets: Default::default(),
            custom_actions: Default::default(),
            im_layout_mapping: Default::default(),
            im_font_mapping: Default::default(),
        }
    }

    pub fn load(&mut self, config: &Config) -> Result<()> {
        let mut themes: HashMap<String, IcedTheme> = IcedTheme::ALL
            .iter()
            .filter(|t| BUILTIN_ICED_THEMES.iter().any(|bt| bt == &t.to_string()))
            .map(|t| (t.to_string(), t.clone()))
            .collect();
        init_confs::<_, Theme>(&xdg_config_folders_if_empty(
            config.theme_folders(),
            "themes",
        ))?
        .into_iter()
        .for_each(|(name, theme)| {
            themes.insert(name, theme.iced_theme().clone());
        });
        let mut theme_names = themes.values().map(|t| t.to_string()).collect::<Vec<_>>();
        theme_names.sort_unstable();
        theme_names.insert(0, "Auto".to_string());

        let key_area_layouts = init_confs(&xdg_config_folders_if_empty(
            config.key_area_layout_folders(),
            "layouts",
        ))?;
        let mut layout_names: Vec<String> = key_area_layouts.keys().cloned().collect();
        layout_names.sort_unstable();
        let key_sets = init_confs(&xdg_config_folders_if_empty(
            config.key_set_folders(),
            "key_sets",
        ))?;
        let custom_actions = init_confs(&xdg_config_folders_if_empty(
            config.custom_action_folders(),
            "custom_actions",
        ))?;
        let im_layout_mapping = config.im_layout_mapping().clone();
        let im_font_mapping = config
            .im_font_mapping()
            .iter()
            .map(|(k, v)| (k.clone(), font::load(v)))
            .collect();

        // replace only when all assets are loaded
        *self = Self {
            theme_names,
            themes,
            default_key_area_layouts: (
                key_area_layouts
                    .get(config.default_landscape_layout())
                    .cloned()
                    .unwrap_or(self.builtin_key_area_layouts.0.clone()),
                key_area_layouts
                    .get(config.default_portrait_layout())
                    .cloned()
                    .unwrap_or(self.builtin_key_area_layouts.1.clone()),
            ),
            layout_names,
            key_area_layouts,
            key_sets,
            custom_actions,
            im_layout_mapping,
            im_font_mapping,
            builtin_key_area_layouts: self.builtin_key_area_layouts.clone(),
            builtin_key_set: self.builtin_key_set.clone(),
        };
        Ok(())
    }

    pub fn theme_names(&self) -> &[String] {
        &self.theme_names
    }

    pub fn theme(&self, name: &str) -> Option<&IcedTheme> {
        self.themes.get(name)
    }

    fn default_key_area_layout(&self, portrait: bool) -> Rc<KeyAreaLayout> {
        if portrait {
            self.default_key_area_layouts.1.clone()
        } else {
            self.default_key_area_layouts.0.clone()
        }
    }

    fn key_area_layout(&self, name: &str) -> Option<Rc<KeyAreaLayout>> {
        self.key_area_layouts.get(name).cloned()
    }

    pub fn key(&self, key_id: &KeyId) -> Option<&Key> {
        let key_set = if let Some(key_set) = &key_id.key_set() {
            match self.key_sets.get(key_set) {
                Some(key_set) => key_set,
                None => {
                    tracing::warn!("key_set[{}] not found, default is used", key_set);
                    &self.builtin_key_set
                }
            }
        } else {
            &self.builtin_key_set
        };
        key_set.keys().get(key_id.key_name())
    }

    pub fn font_by_im(&self, im_name: &str) -> Font {
        self.im_font_mapping
            .get(im_name)
            .cloned()
            .unwrap_or_default()
    }

    pub fn key_area_layout_by_im(&self, im_name: &str, portrait: bool) -> Rc<KeyAreaLayout> {
        let mapping = if portrait {
            self.im_layout_mapping.get("portrait")
        } else {
            self.im_layout_mapping.get("landscape")
        };
        mapping
            .and_then(|m| m.get(im_name))
            .and_then(|layout_name| self.key_area_layout(layout_name))
            .unwrap_or_else(|| self.default_key_area_layout(portrait))
    }

    pub fn custom_action(&self, name: &str) -> Option<Rc<CustomAction>> {
        self.custom_actions.get(name).cloned()
    }

    pub fn custom_actions(&self) -> Vec<Rc<CustomAction>> {
        self.custom_actions.values().cloned().collect()
    }

    pub fn sync_default_layouts(&mut self, config: &Config) {
        let default_key_area_layouts = (
            self.key_area_layouts
                .get(config.default_landscape_layout())
                .cloned()
                .unwrap_or_else(|| {
                    if !config.default_landscape_layout().is_empty() {
                        tracing::warn!(
                            "default_landscape_layout[{}] not found",
                            config.default_landscape_layout()
                        );
                    }
                    self.builtin_key_area_layouts.0.clone()
                }),
            self.key_area_layouts
                .get(config.default_portrait_layout())
                .cloned()
                .unwrap_or_else(|| {
                    if !config.default_portrait_layout().is_empty() {
                        tracing::warn!(
                            "default_portrait_layout[{}] not found",
                            config.default_portrait_layout()
                        );
                    }
                    self.builtin_key_area_layouts.1.clone()
                }),
        );
        self.default_key_area_layouts = default_key_area_layouts;
    }

    pub fn layout_names(&self) -> &[String] {
        &self.layout_names
    }
}

fn xdg_config_folders_if_empty<'a>(dir_paths: &'a [PathBuf], sub_dir: &str) -> Cow<'a, [PathBuf]> {
    if dir_paths.is_empty() {
        let mut paths = vec![];
        if let Ok(config_dir_paths) = env::var("XDG_CONFIG_DIRS") {
            for path in config_dir_paths.split(":") {
                paths.push(path.trim().to_string());
            }
        }
        if let Ok(config_home_path) = env::var("XDG_CONFIG_HOME") {
            paths.push(config_home_path.trim().to_string());
        } else if let Ok(home_path) = env::var("HOME") {
            paths.push(format!("{home_path}/.config"));
        }

        paths
            .into_iter()
            .filter(|p| !p.is_empty())
            .map(|p| {
                let mut buf = PathBuf::from(p);
                buf.push("fcitx5-osk");
                buf.push(sub_dir);
                buf
            })
            .collect::<Vec<_>>()
            .into()
    } else {
        dir_paths.into()
    }
}

fn init_confs<'de, K, V>(dir_paths: &[PathBuf]) -> Result<HashMap<K, Rc<V>>>
where
    V: IdAndConfigPath<IdType = K> + Deserialize<'de>,
    K: Clone + Display + Eq + Hash,
{
    let mut m = HashMap::<K, Rc<V>>::new();
    for dir_path in dir_paths {
        if !dir_path.exists() {
            continue;
        }
        for file in dir_path.read_dir()? {
            let file = file?;
            let file_path = file.path();
            if let Some("toml") = file_path.extension().and_then(|p| p.to_str()) {
                let mut figment = Figment::new().merge(Toml::file(file_path));

                // Merge override files under .d
                let mut dot_d_path = file.path();
                if let Some(file_name) = dot_d_path.file_name().and_then(|n| n.to_str()) {
                    dot_d_path.set_file_name(format!("{file_name}.d"));
                    if dot_d_path.is_dir() {
                        for custom_file in dot_d_path.read_dir()? {
                            let custom_file_path = custom_file?.path();
                            if let Some("toml") =
                                custom_file_path.extension().and_then(|p| p.to_str())
                            {
                                figment = figment.merge(Toml::file(custom_file_path));
                            }
                        }
                    }
                }

                let mut new: V = figment.extract()?;
                new.set_path(file.path());
                let new = Rc::new(new);
                m.entry(new.id().clone())
                    .and_modify(|old| {
                        tracing::warn!(
                            "Duplicate configs for id: {}, {:?} and {:?}, later will be used",
                            old.id(),
                            old.path(),
                            new.path()
                        );
                        *old = new.clone();
                    })
                    .or_insert(new.clone());
                tracing::debug!("Load {} from {:?}", new.id(), file.path());
            }
        }
    }
    Ok(m)
}

fn init_default<'de, T>(s: &str) -> Result<T>
where
    T: Deserialize<'de>,
{
    let figment = Figment::new().merge(Toml::string(s));
    Ok(figment.extract()?)
}
