//! 后台扫描页 OCR 工作线程：独立打开 PDFDocument、渲染与 Vision 识别全在工作线程完成。
//! 主线程永不调用 Vision OCR，因此扫描版 PDF 打开、翻页、演员扫描和搜索都不会卡住界面。

use std::path::PathBuf;

use crossbeam_channel::{Receiver, Sender, bounded};
use objc2::rc::{Retained, autoreleasepool};
use objc2_pdf_kit::PDFDocument;

use crate::pdf_engine::{ocr_pdf_page_standalone, open_pdf_doc_standalone};

#[derive(Debug, Clone)]
pub struct OcrJob {
    pub path: PathBuf,
    pub page: usize,
}

#[derive(Debug, Clone)]
pub struct OcrDone {
    pub path: PathBuf,
    pub page: usize,
    pub text: Option<String>,
}

pub fn spawn_pdf_ocr_worker() -> (Sender<OcrJob>, Receiver<OcrDone>) {
    // 有界队列：避免对几百页扫描 PDF 预扫描时堆积无限任务
    let (job_tx, job_rx) = bounded::<OcrJob>(24);
    let (done_tx, done_rx) = bounded::<OcrDone>(24);

    std::thread::Builder::new()
        .name("fxrbook-pdf-ocr".to_string())
        .spawn(move || {
            let mut cached_doc: Option<(PathBuf, Retained<PDFDocument>)> = None;
            while let Ok(job) = job_rx.recv() {
                let text = autoreleasepool(|_| {
                    let need_open = match &cached_doc {
                        Some((p, _)) => p != &job.path,
                        None => true,
                    };
                    if need_open {
                        cached_doc = open_pdf_doc_standalone(&job.path).map(|d| (job.path.clone(), d));
                    }
                    let doc = match &cached_doc {
                        Some((_, d)) => d.clone(),
                        None => return None,
                    };
                    ocr_pdf_page_standalone(&doc, job.page)
                });
                if done_tx.send(OcrDone { path: job.path, page: job.page, text }).is_err() {
                    break;
                }
            }
        })
        .expect("启动后台 OCR 线程失败");

    (job_tx, done_rx)
}
