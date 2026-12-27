mod import;
#[cfg(target_os = "linux")]
mod x11;

use gpui::{
    App, Application, Bounds, Context, PathPromptOptions, Window, WindowBounds, WindowOptions, div,
    prelude::*, px, relative, rgb, size,
};
use std::{
    cell::RefCell, collections::BTreeSet, ffi::OsString, path::PathBuf, rc::Rc, sync::Arc,
    time::Duration,
};

use super::{Device, Report, Services, Settings};

const MODULES: [(&str, &str); 7] = [
    ("drawing", "Drawing"),
    ("mask", "Mask"),
    ("motion", "Motion"),
    ("warp", "Warp"),
    ("timing", "Audio"),
    ("blur", "Blur"),
    ("muxing", "Muxing"),
];

type WindowResult = Rc<RefCell<Result<(), String>>>;

const TITLE: &str = concat!("Hephaestus ", env!("CARGO_PKG_VERSION"));

#[derive(Clone, Copy, PartialEq, Default)]
enum Tab {
    #[default]
    Install,
    Check,
    Settings,
}

#[derive(Clone, Copy)]
enum Target {
    Home,
    Profile,
    Separator,
    Models,
}

fn module_name(id: &str) -> &'static str {
    MODULES
        .iter()
        .find(|&&(module, _)| module == id)
        .map_or("All modules", |&(_, label)| label)
}

fn picker_error(error: impl std::fmt::Display) -> String {
    let message = error.to_string();
    #[cfg(target_os = "linux")]
    if message.to_ascii_lowercase().contains("portal") {
        return "File chooser unavailable. Check xdg-desktop-portal or merge the portable folders manually.".into();
    }
    message
}

#[derive(Clone, Copy, PartialEq)]
enum ImportStage {
    Choosing,
    Copying,
}

#[derive(Default)]
struct Installer {
    tab: Tab,
    services: Option<&'static Services>,
    embedded: bool,
    settings: Settings,
    probing: bool,
    settings_status: String,
    results: Vec<(&'static str, Result<Report, String>)>,
    checking: bool,
    check_total: usize,
    generation: u64,
    home: PathBuf,
    profile: PathBuf,
    modules: BTreeSet<String>,
    installed: BTreeSet<String>,
    vocals: BTreeSet<String>,
    installed_vocals: BTreeSet<String>,
    progress: Arc<hephaestus_package::InstallProgress>,
    missing_host: bool,
    estimate: String,
    revision: u64,
    status: String,
    busy: bool,
    importing: Option<ImportStage>,
    completed: bool,
}

impl Installer {
    fn load_modules(&mut self) {
        self.installed = hephaestus_package::installed_modules(&self.home);
        self.installed_vocals = hephaestus_package::installed_vocal_profiles(&self.home);
        self.vocals.extend(self.installed_vocals.iter().cloned());
        self.modules.extend(self.installed.iter().cloned());
    }

    fn estimate(&mut self, cx: &mut Context<Self>) {
        self.revision += 1;
        let revision = self.revision;
        let (home, profile, mut modules) = (
            self.home.clone(),
            self.profile.clone(),
            self.modules.clone(),
        );
        let device = self.settings.device.as_str();
        let all = modules.is_empty();
        let vocals = if all {
            modules.extend(MODULES.iter().map(|&(id, _)| id.to_owned()));
            hephaestus_package::packaged_profiles()
        } else if modules.contains("timing") {
            self.vocals.clone()
        } else {
            BTreeSet::new()
        };
        self.estimate = "Calculating space…".into();
        let calculation = cx.background_executor().spawn(async move {
            let target = hephaestus_package::host::resolve("existing", &profile, &home);
            let missing_host = target.is_err();
            let estimate = target.and_then(|managed| {
                hephaestus_package::install_size(
                    &home, &profile, &modules, &vocals, managed, device,
                )
            });
            (estimate, missing_host)
        });
        cx.spawn(async move |view, cx| {
            let (result, missing_host) = calculation.await;
            let _ = view.update(cx, |view, cx| {
                if view.revision == revision {
                    view.missing_host = missing_host;
                    view.estimate = match result {
                        Ok(size) => format!(
                            "Offline   ·   Space needed: {:.1} MB   ·   Available: {:.1} MB",
                            size.required as f64 / 1e6,
                            size.available as f64 / 1e6
                        ),
                        Err(error) => format!("Space estimate unavailable: {error}"),
                    };
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn browse(&mut self, target: Target, cx: &mut Context<Self>) {
        let dialog = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose folder".into()),
        });
        cx.spawn(async move |view, cx| {
            let result = dialog
                .await
                .map_err(picker_error)
                .and_then(|paths| paths.map_err(picker_error));
            let _ = view.update(cx, |view, cx| {
                match result {
                    Ok(Some(paths)) => {
                        let Some(path) = paths.into_iter().next() else {
                            return;
                        };
                        match target {
                            Target::Separator | Target::Models => view.settings_status.clear(),
                            Target::Home | Target::Profile => view.status.clear(),
                        }
                        match target {
                            Target::Separator => view.settings.separator = Some(path),
                            Target::Models => view.settings.separator_models = Some(path),
                            Target::Home | Target::Profile => {
                                view.relocate(target, path, cx);
                            }
                        }
                    }
                    Err(error) => match target {
                        Target::Separator | Target::Models => view.settings_status = error,
                        Target::Home | Target::Profile => view.status = error,
                    },
                    Ok(None) => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn relocate(&mut self, target: Target, path: PathBuf, cx: &mut Context<Self>) {
        let previous_home = self.home.clone();
        if matches!(target, Target::Profile) {
            if hephaestus_package::default_home(&self.profile)
                .ok()
                .as_ref()
                == Some(&self.home)
            {
                match hephaestus_package::default_home(&path) {
                    Ok(home) => self.home = home,
                    Err(error) => {
                        self.status = error.to_string();
                        return;
                    }
                }
            }
            self.profile = path;
        } else {
            self.home = path;
        }
        if self.home != previous_home || matches!(target, Target::Profile) {
            if let Some(services) = self.services {
                self.settings = (services.load_settings)(&self.profile, &self.home);
                self.settings_status.clear();
            }
            self.modules.clear();
            self.vocals.clear();
            self.load_modules();
            self.generation += 1;
            self.results.clear();
            self.checking = false;
            self.probe(cx);
        }
        self.estimate(cx);
    }

    fn start(&mut self, all: bool, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if self.checking {
            self.status = "Wait for the check to finish before installing.".into();
            cx.notify();
            return;
        }
        if all {
            self.vocals.extend(hephaestus_package::packaged_profiles());
            self.modules
                .extend(MODULES.iter().map(|&(id, _)| id.to_owned()));
            self.estimate(cx);
        }
        let modules = self.modules.iter().cloned().collect::<Vec<_>>().join(",");
        let device = if self.settings.device == Device::Cuda
            && !self.installed.is_empty()
            && self.services.is_some_and(|services| {
                (services.load_settings)(&self.profile, &self.home).device == Device::Cuda
            })
        {
            "installed"
        } else {
            self.settings.device.as_str()
        };
        let args = vec![
            OsString::from("--home"),
            self.home.clone().into_os_string(),
            "--aegisub".into(),
            self.profile.clone().into_os_string(),
            "--host".into(),
            "existing".into(),
            "--device".into(),
            device.into(),
            "--modules".into(),
            modules.into(),
            "--vocals".into(),
            if self.modules.contains("timing") && !self.vocals.is_empty() {
                self.vocals
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(",")
                    .into()
            } else {
                "none".into()
            },
        ];
        self.install(args, None, cx);
    }

    fn install(
        &mut self,
        args: Vec<OsString>,
        completion: Option<WindowResult>,
        cx: &mut Context<Self>,
    ) {
        self.busy = true;
        self.status = "Verifying and installing selected resources…".into();
        self.progress = Arc::default();
        let migrating = hephaestus_package::legacy_install(&self.home);
        let progress = self.progress.clone();
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(150))
                    .await;
                if !matches!(
                    view.update(cx, |v, cx| {
                        if v.busy {
                            cx.notify();
                        }
                        v.busy
                    }),
                    Ok(true)
                ) {
                    break;
                }
            }
        })
        .detach();
        let installation = cx
            .background_executor()
            .spawn(async move { hephaestus_package::run_with_progress(&args, &progress) });
        cx.spawn(async move |view, cx| {
            let result = installation.await;
            let _ = view.update(cx, |view, cx| {
                view.busy = false;
                if let Some(completion) = completion {
                    *completion.borrow_mut() = result;
                    cx.quit();
                    return;
                }
                view.completed = result.is_ok();
                view.status = result.err().unwrap_or_else(|| {
                    if migrating {
                        let mut status = String::from("Updated from 2.2. Previous files were kept. Import the new CUDA provider if needed.");
                        if view.vocals.contains("quality")
                            && !hephaestus_package::packaged_profiles().contains("quality")
                            && !view.home.join(hephaestus_package::QUALITY_MODEL).is_file()
                        {
                            status.push_str(" Import a valid model to enable Quality.");
                        }
                        status
                    } else if view.embedded {
                        "Installation complete. Reload Automation scripts in Aegisub.".into()
                    } else {
                        "Installation complete.".into()
                    }
                });
                view.load_modules();
                if view.completed {
                    if hephaestus_package::cleanup_pending(&view.home) {
                        view.status.push_str(" Previous files remain in use or were modified. Close the old tools and retry.");
                    }
                    view.generation += 1;
                    view.results.clear();
                    if let Some(services) = view.services {
                        view.settings = (services.load_settings)(&view.profile, &view.home);
                    }
                    view.probe(cx);
                } else {
                    view.estimate(cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn launch(&mut self, cx: &mut Context<Self>) {
        let home = self.home.clone();
        let profile = self.profile.clone();
        let launch = cx
            .background_executor()
            .spawn(async move { hephaestus_package::host::launch(&home, &profile) });
        cx.spawn(async move |view, cx| {
            if let Err(error) = launch.await {
                let _ = view.update(cx, |view, cx| {
                    view.status = error.to_string();
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn probe(&mut self, cx: &mut Context<Self>) {
        let Some(services) = self.services else {
            return;
        };
        self.probing = true;
        let home = self.home.clone();
        let detection = cx
            .background_executor()
            .spawn(async move { (services.devices)() });
        cx.spawn(async move |view, cx| {
            let (available, adapter) = detection.await;
            let _ = view.update(cx, |v, cx| {
                if v.home == home {
                    v.probing = false;
                    v.settings.available = available;
                    v.settings.adapter = adapter;
                    if !v.settings.available.contains(&v.settings.device) {
                        v.settings.device = Device::Auto;
                        v.estimate(cx);
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn check(&mut self, modules: Vec<&'static str>, cx: &mut Context<Self>) {
        let Some(services) = self.services else {
            return;
        };
        if self.checking || self.busy || modules.is_empty() {
            return;
        }
        self.generation += 1;
        let generation = self.generation;
        self.checking = true;
        self.results.clear();
        self.check_total = modules.len();
        let (home, profile, device) = (
            self.home.clone(),
            self.profile.clone(),
            self.settings.device,
        );
        cx.spawn(async move |view, cx| {
            let (modules, result) = cx
                .background_executor()
                .spawn(async move {
                    let result = (services.doctor)(&home, &profile, &modules, device);
                    (modules, result)
                })
                .await;
            let _ = view.update(cx, |v, cx| {
                if v.generation == generation {
                    v.results = match result {
                        Ok(reports) => modules
                            .into_iter()
                            .zip(reports.into_iter().map(Ok))
                            .collect(),
                        Err(error) => modules
                            .into_iter()
                            .map(|id| (id, Err(error.clone())))
                            .collect(),
                    };
                    v.checking = false;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(services) = self.services else {
            return;
        };
        self.settings.home = self.home.clone();
        self.settings_status = match (services.save)(&self.profile, &self.settings) {
            Ok(()) => "Settings saved. Aegisub uses them on the next Hephaestus action.".into(),
            Err(error) => error,
        };
        cx.notify();
    }

    fn report_text(&self) -> String {
        let mut text = format!(
            "{TITLE}\n{}\nDevice: {}\n",
            self.home.display(),
            self.settings.device.as_str()
        );
        for (module, result) in &self.results {
            match result {
                Err(error) => text += &format!("\n{}: {error}\n", module_name(module)),
                Ok(report) => {
                    text += &format!(
                        "\n{} · {} · backend {}\n",
                        module_name(module),
                        if report.ready { "Ready" } else { "Not ready" },
                        report.version
                    );
                    for finding in &report.findings {
                        text += &format!(
                            "  [{}] {}: {}\n",
                            status(finding),
                            finding.name,
                            finding.detail
                        );
                    }
                }
            }
        }
        text
    }

    fn path_row(
        &self,
        target: Target,
        choose: &'static str,
        reset: &'static str,
        placeholder: &'static str,
        path: Option<&PathBuf>,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div().flex_1().truncate().child(
                    path.map_or_else(|| placeholder.to_string(), |p| p.display().to_string()),
                ),
            )
            .child(
                super::button(choose, false)
                    .on_click(cx.listener(move |v, _, _, cx| v.browse(target, cx))),
            )
            .when(path.is_some(), |row| {
                row.child(
                    super::button(reset, false).on_click(cx.listener(move |v, _, _, cx| {
                        match target {
                            Target::Separator => v.settings.separator = None,
                            Target::Models => v.settings.separator_models = None,
                            Target::Home | Target::Profile => return,
                        }
                        cx.notify();
                    })),
                )
            })
    }

    fn check_view(
        &self,
        view: gpui::Stateful<gpui::Div>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let idle = !self.checking;
        let installed: Vec<&'static str> = MODULES
            .iter()
            .map(|&(id, _)| id)
            .filter(|id| self.installed.contains(*id))
            .collect();
        let mut actions = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .child(super::button("Check installed", true).when(
                idle && !installed.is_empty(),
                |b| {
                    let modules = installed.clone();
                    b.on_click(cx.listener(move |v, _, _, cx| v.check(modules.clone(), cx)))
                },
            ))
            .child(super::button("Check everything", false).when(idle, |b| {
                b.on_click(cx.listener(|v, _, _, cx| v.check(vec!["all"], cx)))
            }));
        for &id in &installed {
            actions = actions.child(super::button(module_name(id), false).when(idle, |b| {
                b.on_click(cx.listener(move |v, _, _, cx| v.check(vec![id], cx)))
            }));
        }
        let done = self.results.len();
        let summary = if self.checking {
            if self.check_total > 1 {
                format!(
                    "Checking {} installed tools and shared resources…",
                    self.check_total
                )
            } else {
                "Checking the installation…".into()
            }
        } else if self.results.is_empty() {
            if installed.is_empty() {
                "No modules are installed in this folder. Check everything runs every diagnostic."
                    .into()
            } else {
                "Choose what to check. Diagnostics run on the selected compute device.".into()
            }
        } else {
            let ready = self
                .results
                .iter()
                .filter(|(_, r)| r.as_ref().is_ok_and(|r| r.ready))
                .count();
            format!(
                "{ready} of {done} ready · Device: {}",
                self.settings.device.as_str()
            )
        };
        let mut results = div()
            .id("check-results")
            .h(px(330.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1()
            .p_3()
            .rounded_md()
            .bg(rgb(0x15181c))
            .text_sm();
        for (module, result) in &self.results {
            match result {
                Err(error) => {
                    results = results.child(
                        div()
                            .text_color(rgb(0xe07a6a))
                            .child(format!("{}: {error}", module_name(module))),
                    )
                }
                Ok(report) => {
                    results = results.child(
                        div()
                            .pt_2()
                            .text_color(rgb(if report.ready { 0x8fc48a } else { 0xe07a6a }))
                            .child(format!(
                                "{} · {} · backend {}",
                                module_name(module),
                                if report.ready { "Ready" } else { "Not ready" },
                                report.version
                            )),
                    );
                    for finding in &report.findings {
                        let color = if finding.ready {
                            0x8fc48a
                        } else if finding.required {
                            0xe07a6a
                        } else {
                            0xd8b35a
                        };
                        results = results.child(
                            div()
                                .flex()
                                .gap_2()
                                .child(
                                    div()
                                        .w(px(72.))
                                        .flex_shrink_0()
                                        .text_color(rgb(color))
                                        .child(status(finding)),
                                )
                                .child(
                                    div()
                                        .w(px(180.))
                                        .flex_shrink_0()
                                        .child(finding.name.clone()),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .text_color(rgb(0xc9c5bd))
                                        .child(finding.detail.clone()),
                                ),
                        );
                    }
                }
            }
        }
        view.child(actions)
            .child(summary)
            .child(results)
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .when(!self.results.is_empty(), |d| {
                        d.child(super::button("Copy report", false).on_click(cx.listener(
                            |v, _, _, cx| {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                    v.report_text(),
                                ));
                            },
                        )))
                    })
                    .child(super::button("Close", false).on_click(|_, w, _| w.remove_window())),
            )
    }

    fn settings_view(
        &self,
        view: gpui::Stateful<gpui::Div>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let mut devices = div().flex().flex_wrap().gap_2();
        for (device, label) in [
            (Device::Auto, "Auto"),
            (Device::Cpu, "CPU"),
            (Device::Cuda, "CUDA"),
        ] {
            if !self.settings.available.contains(&device) {
                continue;
            }
            devices = devices.child(
                super::button(label, self.settings.device == device).on_click(cx.listener(
                    move |v, _, _, cx| {
                        v.settings.device = device;
                        v.results.clear();
                        v.generation += 1;
                        v.checking = false;
                        v.estimate(cx);
                        cx.notify();
                    },
                )),
            );
        }
        view.child("Installation folder")
            .child(div().text_sm().child(self.home.display().to_string()))
            .child("Compute device")
            .child(devices)
            .child(if self.probing {
                "Detecting compute devices…".to_string()
            } else {
                self.settings.adapter.clone().unwrap_or_else(|| {
                    if cfg!(target_os = "macos") {
                        "CPU inference. Metal renders the interface.".into()
                    } else {
                        "No CUDA adapter detected.".into()
                    }
                })
            })
            .when(!self.checking && !self.installed.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .when(self.installed.contains("timing"), |row| {
                            row.child(super::button("Import model", false).on_click(cx.listener(
                                |view, _, _, cx| view.import(import::Resource::Model, cx),
                            )))
                        })
                        .when(!cfg!(target_os = "macos"), |row| {
                            row.child(super::button("Import CUDA folder", false).on_click(
                                cx.listener(|view, _, _, cx| {
                                    view.import(import::Resource::Cuda, cx)
                                }),
                            ))
                        }),
                )
            })
            .child("Vocal separation · Local models run without Python")
            .child(self.path_row(
                Target::Separator,
                "Legacy models",
                "Clear path",
                "Optional folder containing models/fast or models/quality",
                self.settings.separator.as_ref(),
                cx,
            ))
            .child(self.path_row(
                Target::Models,
                "Choose models",
                "Reset models",
                "Installed or imported models",
                self.settings.separator_models.as_ref(),
                cx,
            ))
            .child(self.settings_status.clone())
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(super::button("Close", false).on_click(|_, w, _| w.remove_window()))
                    .child(
                        super::button("Save settings", true)
                            .on_click(cx.listener(|v, _, _, cx| v.save(cx))),
                    ),
            )
    }
}

fn status(finding: &super::Finding) -> &'static str {
    if finding.ready {
        "OK"
    } else if finding.required {
        "Missing"
    } else {
        "Optional"
    }
}

impl Render for Installer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut view = div()
            .id("installation")
            .size_full()
            .overflow_y_scroll()
            .p_6()
            .flex()
            .flex_col()
            .gap_3()
            .bg(rgb(0x1c2025))
            .text_color(rgb(0xf0eee9))
            .child(super::heading(TITLE))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .text_sm()
                    .text_color(rgb(0xa9a49b))
                    .child("by Kiterow · github.com/Kiterowx/Hephaestus"),
            );
        if let Some(stage) = self.importing {
            return view.child(match stage {
                ImportStage::Choosing => {
                    "Select a local file or folder, or cancel to return to Settings."
                }
                ImportStage::Copying => {
                    "Importing local files. The original files will stay in place."
                }
            });
        }
        if self.busy {
            let (stage, fraction) = self.progress.snapshot();
            return view
                .child(if stage.is_empty() {
                    self.status.clone()
                } else {
                    stage
                })
                .when_some(fraction, |d, f| {
                    d.child(
                        div()
                            .h(px(5.))
                            .w_full()
                            .bg(rgb(0x404449))
                            .child(div().h_full().w(relative(f)).bg(rgb(0xd08a45))),
                    )
                })
                .child(div().flex_1())
                .when(self.progress.can_cancel(), |d| {
                    d.child(
                        super::button("Cancel installation", false).on_click(cx.listener(
                            |v, _, _, cx| {
                                v.progress.cancel();
                                cx.notify();
                            },
                        )),
                    )
                });
        }
        if self.services.is_some() {
            let mut tabs = div().flex().gap_2();
            for (tab, label) in [
                (Tab::Install, "Install"),
                (Tab::Check, "Check"),
                (Tab::Settings, "Settings"),
            ] {
                tabs = tabs.child(super::button(label, self.tab == tab).on_click(cx.listener(
                    move |v, _, _, cx| {
                        v.tab = tab;
                        cx.notify();
                    },
                )));
            }
            view = view.child(tabs);
        }
        match self.tab {
            Tab::Check => return self.check_view(view, cx),
            Tab::Settings => return self.settings_view(view, cx),
            Tab::Install => {}
        }
        for (target, label, button, path) in [
            (
                Target::Home,
                "Installation folder",
                "Choose installation folder",
                &self.home,
            ),
            (
                Target::Profile,
                "Aegisub folder",
                "Choose Aegisub folder",
                &self.profile,
            ),
        ] {
            let row = div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .child(path.display().to_string()),
                )
                .when(!self.busy && !self.completed, |d| {
                    d.child(
                        super::button(button, false)
                            .on_click(cx.listener(move |v, _, _, cx| v.browse(target, cx))),
                    )
                });
            view = view.child(label).child(row);
        }
        if self.missing_host {
            view = view.child("Choose the Aegisub folder or an existing Automation profile.");
        }
        let mut tools = div().flex().flex_wrap().gap_2();
        for (module, label) in MODULES {
            let active = self.modules.contains(module);
            let installed = self.installed.contains(module);
            tools = tools.child(
                super::button(label, active)
                    .when(installed, |b| b.cursor_default().opacity(0.65))
                    .when(!self.busy && !self.completed && !installed, |b| {
                        b.on_click(cx.listener(move |v, _, _, cx| {
                            if !v.modules.remove(module) {
                                v.modules.insert(module.into());
                            }
                            v.estimate(cx);
                            cx.notify();
                        }))
                    }),
            );
        }
        let timing = self.modules.contains("timing");
        let packaged = hephaestus_package::packaged_profiles();
        let full = self.modules.len() == MODULES.len() && packaged.is_subset(&self.vocals);
        let mut profiles = div()
            .flex()
            .gap_2()
            .items_center()
            .child("Vocal separation");
        for (profile, label) in [("fast", "Fast"), ("quality", "Quality")] {
            if !hephaestus_package::packaged_profiles().contains(profile) {
                continue;
            }
            let installed = self.installed_vocals.contains(profile);
            profiles = profiles.child(
                super::button(label, self.vocals.contains(profile))
                    .when(installed, |b| b.cursor_default().opacity(0.65))
                    .when(!installed && !self.busy && !self.completed, |b| {
                        b.on_click(cx.listener(move |v, _, _, cx| {
                            if !v.vocals.remove(profile) {
                                v.vocals.insert(profile.into());
                            }
                            v.estimate(cx);
                            cx.notify();
                        }))
                    }),
            );
        }
        view.child(if self.installed.is_empty() {
            "Tools"
        } else {
            "Tools · Installed tools stay selected"
        })
        .child(tools)
        .when(timing, |d| d.child(profiles))
        .when(!self.completed, |d| d.child(self.estimate.clone()))
        .child(self.status.clone())
        .child(div().flex_1())
        .child(
            div()
                .flex()
                .justify_end()
                .gap_2()
                .when(
                    !self.busy
                        && !self.embedded
                        && !self.missing_host
                        && (self.completed || self.home.join("native.json").is_file()),
                    |d| {
                        d.child(
                            super::button("Open Aegisub", false)
                                .on_click(cx.listener(|view, _, _, cx| view.launch(cx))),
                        )
                    },
                )
                .when(!self.busy, |d| {
                    d.child(
                        super::button(if self.completed { "Close" } else { "Cancel" }, false)
                            .on_click(|_, w, _| w.remove_window()),
                    )
                })
                .when(
                    !self.busy && !self.completed && !self.missing_host && !self.modules.is_empty(),
                    |d| {
                        d.child(
                            super::button(
                                if full {
                                    if self.installed.len() == MODULES.len()
                                        && packaged.is_subset(&self.installed_vocals)
                                    {
                                        "Update all"
                                    } else {
                                        "Install all"
                                    }
                                } else if self.modules == self.installed
                                    && self.vocals == self.installed_vocals
                                {
                                    "Update installed"
                                } else {
                                    "Install selected"
                                },
                                true,
                            )
                            .on_click(cx.listener(|v, _, _, cx| v.start(false, cx))),
                        )
                    },
                )
                .when(
                    !self.busy && !self.completed && !self.missing_host && !full,
                    |d| {
                        d.child(
                            super::button("Install all", self.modules.is_empty())
                                .on_click(cx.listener(|v, _, _, cx| v.start(true, cx))),
                        )
                    },
                ),
        )
    }
}

pub enum InstallWindow {
    Setup {
        profile: PathBuf,
        settings: Settings,
        services: &'static Services,
        embedded: bool,
    },
    Progress(Vec<OsString>),
}

pub fn open(mode: InstallWindow) -> Result<(), String> {
    let setup = matches!(&mode, InstallWindow::Setup { .. });
    let result = Rc::new(RefCell::new(if setup {
        Ok(())
    } else {
        Err("Installation cancelled.".into())
    }));
    let copy = result.clone();
    Application::new()
        .with_assets(super::Artwork)
        .run(move |cx: &mut App| {
            cx.on_window_closed(|cx| {
                if cx.windows().is_empty() {
                    cx.quit()
                }
            })
            .detach();
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    if setup {
                        size(px(720.), px(720.))
                    } else {
                        size(px(520.), px(220.))
                    },
                    cx,
                ))),
                ..Default::default()
            };
            let completion = copy.clone();
            if let Err(error) = cx.open_window(options, move |w, cx| {
                w.set_window_title(TITLE);
                let installer = cx.new(|cx| {
                    let mut installer = Installer::default();
                    #[cfg(target_os = "linux")]
                    if cx.compositor_name() == "X11" {
                        x11::watch_display(cx);
                    }
                    match mode {
                        InstallWindow::Setup {
                            profile,
                            settings,
                            services,
                            embedded,
                        } => {
                            installer.home = settings.home.clone();
                            installer.profile = profile;
                            installer.settings = settings;
                            installer.services = Some(services);
                            installer.embedded = embedded;
                            installer.load_modules();
                            installer.estimate(cx);
                            installer.probe(cx);
                        }
                        InstallWindow::Progress(args) => {
                            installer.install(args, Some(completion), cx)
                        }
                    }
                    installer
                });
                let weak = installer.downgrade();
                w.on_window_should_close(cx, move |_, cx| {
                    weak.upgrade().is_none_or(|installer| {
                        let view = installer.read(cx);
                        if view.busy {
                            view.progress.cancel();
                        }
                        !view.busy && view.importing.is_none()
                    })
                });
                installer
            }) {
                *copy.borrow_mut() = Err(error.to_string());
                cx.quit();
            } else {
                hephaestus_frame::activate(cx);
            }
        });
    result.replace(Ok(()))
}
