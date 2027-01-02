//! 后台 PDF 邻页位图预渲染线程：独立在工作线程内打开 PDFDocument，渲染结果以 cpui::Bitmap（Arc<[u8]> 纯像素）跨线程发回主线程。
//! 借鉴 Torto `reader` 层「相邻页后台预取、generation 隔离过期预取结果、UI 线程只做缓存命中绘制」的思路。

use std::path::PathBuf;

use crossbeam_channel::{Receiver, Sender, bounded};
use objc2::rc::{Retained, autoreleasepool};
use objc2_pdf_kit::PDFDocument;

use crate::pdf_engine::{open_pdf_doc_standalone, render_pdf_page_standalone};

#[derive(Debug, Clone)]
pub struct PdfPreJob {
    pub path: PathBuf,
    pub page: usize,
    pub target_w_px: u32,
    pub generation: u64,
}

#[derive(Debug)]
pub struct PdfPreDone {
    pub path: PathBuf,
    pub page: usize,
    pub target_w_px: u32,
    pub generation: u64,
    pub bitmap: Option<cpui::Bitmap>,
}

pub fn spawn_pdf_prerender_worker() -> (Sender<PdfPreJob>, Receiver<PdfPreDone>) {
    let (job_tx, job_rx) = bounded::<PdfPreJob>(16);
    let (done_tx, done_rx) = bounded::<PdfPreDone>(16);

    std::thread::Builder::new()
        .name("fxrbook-pdf-prerender".to_string())
        .spawn(move || {
            let mut cached_doc: Option<(PathBuf, Retained<PDFDocument>)> = None;
            while let Ok(job) = job_rx.recv() {
                let bmp = autoreleasepool(|_| {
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
                    render_pdf_page_standalone(&doc, job.page, job.target_w_px)
                });
                if done_tx.send(PdfPreDone { path: job.path, page: job.page, target_w_px: job.target_w_px, generation: job.generation, bitmap: bmp }).is_err() {
                    break;
                }
            }
        })
        .expect("启动后台 PDF 预渲染线程失败");

    (job_tx, done_rx)
}

#[cfg(test)]
mod pdf_prerender_tests {
    use super::*;

    #[test]
    fn background_worker_renders_real_sample_pdf_page_without_blocking() {
        let dir = std::env::temp_dir().join(format!("fxr_pre_bg_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let paths = crate::samples::ensure_sample_books(&dir);
        let pdf_path = paths.iter().find(|p| p.extension().and_then(|s| s.to_str()) == Some("pdf")).cloned().unwrap();

        let (tx, rx) = spawn_pdf_prerender_worker();
        tx.send(PdfPreJob { path: pdf_path.clone(), page: 1, target_w_px: 720, generation: 7 }).unwrap();
        let done = rx.recv_timeout(std::time::Duration::from_secs(10)).expect("后台预渲染应在超时内返回");
        assert_eq!(done.generation, 7);
        assert_eq!(done.page, 1);
        assert_eq!(done.path, pdf_path);
        let bmp = done.bitmap.expect("真实样例 PDF 第 2 页预渲染应产出位图");
        assert!(bmp.size().0 >= 700 && bmp.size().1 > 700, "位图尺寸应按目标宽度渲染，实际 {:?}", bmp.size());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
