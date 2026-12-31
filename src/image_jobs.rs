//! Only dialogs and committing completed actions belong on the UI thread.
use super::*;
use history::Action;

#[derive(Default)]
pub(super) struct Jobs {
    save: Option<(Request, Pending<output::SavedImage>)>,
    load: Option<Load>,
}

struct Load {
    id: String,
    action: Action,
    clipboard_sequence: Option<u32>,
    task: Pending<Frame>,
}

impl Jobs {
    pub fn saving(&self) -> bool {
        self.save.is_some()
    }
    pub fn disable_history(&mut self) {
        if let Some((request, _)) = &mut self.save
            && let Some(record) = &mut request.history
        {
            record.disable();
        }
    }

    pub fn cancel_deleted(&mut self, id: Option<&str>) {
        if id.is_none()
            && let Some((request, _)) = &mut self.save
        {
            request.history = None;
        }
        if self
            .load
            .as_ref()
            .is_some_and(|load| id.is_none_or(|id| id == load.id))
        {
            self.load = None;
        }
    }
}

pub(super) struct Request {
    image: Arc<Frame>,
    // External saves must not create another history entry. With automatic
    // processing, history always receives the unmodified source.
    history: Option<Box<history::Record>>,
}
impl Request {
    pub fn external(image: Arc<Frame>) -> Self {
        Self {
            image,
            history: None,
        }
    }
    pub fn capture(
        image: Arc<Frame>,
        original: Option<Arc<Frame>>,
        options: &settings::Settings,
    ) -> Self {
        Self {
            history: Some(history::Record::capture(
                original.unwrap_or_else(|| image.clone()),
                "保存",
                options,
            )),
            image,
        }
    }
    fn record(
        self,
        saved: output::SavedImage,
        options: &settings::Settings,
    ) -> Option<Box<history::Record>> {
        let mut record = self.history?;
        record.saved(&self.image, saved.png, options);
        Some(record)
    }
}

// Called by a pin or preview window during DispatchMessageW on the host thread.
pub(super) fn request(owner: HWND, image: Arc<Frame>) {
    HOST_EVENTS.with_borrow_mut(|events| events.push_back(HostEvent::SaveImage(owner, image)));
}

impl App {
    pub(super) fn save_image(&mut self, owner: HWND, request: Request) -> Result<bool> {
        if self.images.saving() {
            return Err(Error::new(E_FAIL, "上一张图片正在保存，请稍后重试"));
        }
        let options = self.options.borrow().clone();
        let owner = if unsafe { IsWindow(Some(owner)) }.as_bool() {
            owner
        } else {
            self.hwnd
        };
        let Some(dest) = output::choose_image(owner, options.format, &options.save_directory)?
        else {
            return Ok(false);
        };
        let frame = request.image.clone();
        let task = self.background_task(
            "st-save",
            WM_HISTORY_READY,
            Box::new(move || dest.save(&frame)),
        )?;
        self.images.save = Some((request, task));
        Ok(true)
    }

    fn saved(&mut self, request: Request, saved: output::SavedImage) {
        let record = request.record(saved, &self.options.borrow());
        if let Some(record) = record {
            self.record_history(record);
        }
    }

    pub(super) fn finish_save(&mut self) {
        if let Some((request, task)) = self.images.save.take() {
            match task.finish() {
                Ok(saved) => self.saved(request, saved),
                Err(e) => log_error("退出时图片保存失败", &e),
            }
        }
    }

    pub(super) fn load_image(
        &mut self,
        source: history::History,
        index: usize,
        id: String,
        action: Action,
    ) -> Result<()> {
        if self.images.load.is_some() {
            return Err(Error::new(E_FAIL, "正在读取上一张截图，请稍后重试"));
        }
        let clipboard_sequence = (action == Action::Copy).then(clipboard::sequence);
        let task = self.background_task(
            "st-history-read",
            WM_HISTORY_READY,
            Box::new(move || source.load(index)),
        )?;
        self.images.load = Some(Load {
            id,
            action,
            clipboard_sequence,
            task,
        });
        Ok(())
    }

    pub(super) fn image_ready(&mut self) {
        if let Some(result) = self
            .images
            .save
            .as_ref()
            .and_then(|(_, task)| task.take_result())
        {
            let (request, _) = self.images.save.take().unwrap();
            match result {
                Ok(saved) => self.saved(request, saved),
                Err(e) => {
                    log_error("图片保存失败", &e);
                    if popup::dialog::confirm(
                        self.hwnd,
                        "图片保存失败",
                        &format!("{}\n要重新选择保存位置吗？", user_message(&e)),
                        "重新保存",
                        false,
                    ) && let Err(error) = self.save_image(self.hwnd, request)
                    {
                        report_error(Some(self.hwnd), "保存失败", &error);
                    }
                }
            }
        }
        if let Some(result) = self
            .images
            .load
            .as_ref()
            .and_then(|load| load.task.take_result())
        {
            let load = self.images.load.take().unwrap();
            if self
                .history
                .as_ref()
                .and_then(|h| h.index_of(&load.id))
                .is_none()
            {
                return;
            }
            let result = result.and_then(|image| match load.action {
                Action::Copy => {
                    if !clipboard::copy_image_if_current(
                        self.hwnd,
                        &image,
                        load.clipboard_sequence,
                    )? {
                        self.notify("剪贴板已有新内容，已取消本次历史复制");
                    }
                    Ok(())
                }
                Action::Pin => {
                    self.pin_image(image);
                    Ok(())
                }
                Action::Save => self
                    .save_image(self.hwnd, Request::external(image.into()))
                    .map(|_| ()),
                _ => Ok(()),
            });
            if let Err(e) = result {
                report_error(Some(self.hwnd), "截图历史操作失败", &e);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clear_while_saving_keeps_export_and_cancels_history() -> Result<()> {
        let frame = Arc::new(output::from_image(image::DynamicImage::new_rgba8(3, 2))?);
        let task = Pending::start(
            "test-export",
            None,
            Box::new(|| Ok(output::SavedImage { png: Some(vec![1]) })),
        )?;
        let mut jobs = Jobs {
            save: Some((
                Request::capture(frame, None, &settings::Settings::default()),
                task,
            )),
            ..Jobs::default()
        };
        jobs.cancel_deleted(Some("unrelated"));
        assert!(jobs.save.as_ref().unwrap().0.history.is_some());
        jobs.cancel_deleted(None);
        let (request, task) = jobs.save.unwrap();
        let result = task.finish()?;
        assert_eq!(result.png, Some(vec![1]));
        assert!(
            request
                .record(result, &settings::Settings::default())
                .is_none()
        );
        Ok(())
    }

    #[test]
    fn only_clean_captures_can_reuse_saved_png() {
        let image = Arc::new(Frame {
            width: 1,
            height: 1,
            bounds: RECT::default(),
            pixels: vec![0; 4],
        });
        let saved = || output::SavedImage { png: Some(vec![1]) };
        let settings = settings::Settings::default();
        assert!(
            Request::external(image.clone())
                .record(saved(), &settings)
                .is_none()
        );
        let record = Request::capture(image.clone(), None, &settings)
            .record(saved(), &settings)
            .unwrap();
        assert_eq!(history::Write::Record(record).bytes(), 1);
        let original = Arc::new((*image).clone());
        let record = Request::capture(image, Some(original.clone()), &settings)
            .record(saved(), &settings)
            .unwrap();
        assert_eq!(Arc::strong_count(&original), 2);
        assert_eq!(history::Write::Record(record).bytes(), 4);
    }

    #[test]
    fn disabling_history_during_export_drops_original_even_if_reenabled() -> Result<()> {
        let settings = settings::Settings::default();
        let frame = Arc::new(output::from_image(image::DynamicImage::new_rgba8(3, 2))?);
        let original = Arc::new((*frame).clone());
        let task = Pending::start(
            "test-export",
            None,
            Box::new(|| Ok(output::SavedImage { png: Some(vec![1]) })),
        )?;
        let mut jobs = Jobs {
            save: Some((
                Request::capture(frame, Some(original.clone()), &settings),
                task,
            )),
            ..Jobs::default()
        };
        jobs.disable_history();
        assert_eq!(Arc::strong_count(&original), 1);
        let (request, task) = jobs.save.unwrap();
        let record = request.record(task.finish()?, &settings).unwrap();
        assert_eq!(history::Write::Record(record).bytes(), 0);
        Ok(())
    }
}
