use super::*;

pub(super) const CUDA_INSTALLED: &str =
    "CUDA provider installed. GPU inference needs CUDA 12 and cuDNN 9.";

#[derive(Clone, Copy)]
pub(super) enum Resource {
    Model,
    Cuda,
}

impl Installer {
    pub(super) fn import(&mut self, resource: Resource, cx: &mut Context<Self>) {
        let Some(services) = self.services else {
            return;
        };
        if self.importing.is_some() || self.busy || self.checking {
            return;
        }
        let model = matches!(resource, Resource::Model);
        let dialog = cx.prompt_for_paths(PathPromptOptions {
            files: model,
            directories: !model,
            multiple: false,
            prompt: Some(
                if model {
                    "Choose BS-RoFormer 317 or MDX-Net Inst HQ 5"
                } else {
                    "Choose the ONNX Runtime CUDA folder"
                }
                .into(),
            ),
        });
        let home = self.home.clone();
        #[cfg(target_os = "linux")]
        let x11_profile = (cx.compositor_name() == "X11").then(|| self.profile.clone());
        self.importing = Some(ImportStage::Choosing);
        cx.notify();
        cx.spawn(async move |view, cx| {
            let result = async {
                let paths = dialog.await.map_err(picker_error)?.map_err(picker_error)?;
                let Some(path) = paths.and_then(|p| p.into_iter().next()) else {
                    return Ok(None);
                };
                view.update(cx, |view, cx| {
                    view.importing = Some(ImportStage::Copying);
                    cx.notify();
                })
                .map_err(|e| e.to_string())?;
                #[cfg(target_os = "linux")]
                if x11_profile.is_some() {
                    x11::show_progress(cx).await;
                }
                cx.background_executor()
                    .spawn(async move {
                        #[cfg(target_os = "linux")]
                        if let Some(profile) = x11_profile {
                            return x11::import(&home, &profile, &path, model).map(Some);
                        }
                        let message = if model {
                            let path = (services.import_model)(&home, &path)?;
                            let name = if path.ends_with("bs-roformer.ckpt") {
                                "Quality (BS-RoFormer)"
                            } else {
                                "Fast (MDX-Net)"
                            };
                            format!("{name} is available. Run Check to verify the session.")
                        } else {
                            hephaestus_package::import_cuda(&home, &path)
                                .map_err(|e| e.to_string())?;
                            CUDA_INSTALLED.into()
                        };
                        Ok::<_, String>(Some(message))
                    })
                    .await
            }
            .await;
            let _ = view.update(cx, |view, cx| {
                view.importing = None;
                match result {
                    Ok(Some(status)) => {
                        view.settings_status = status;
                        view.generation += 1;
                        view.results.clear();
                        view.estimate(cx);
                    }
                    Ok(None) => (),
                    Err(error) => view.settings_status = error,
                }
                cx.notify();
            });
        })
        .detach();
    }
}
