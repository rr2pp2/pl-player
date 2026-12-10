//! Windows のハンドルの小さな包み（閉じ忘れと、スレッドをまたぐ受け渡しのため）

use windows::Win32::Foundation::{CloseHandle, SetHandleInformation, HANDLE, HANDLE_FLAGS, HANDLE_FLAG_INHERIT};

/// 持ち主が1人のハンドル。落とすと閉じる
#[derive(Debug)]
pub(crate) struct Owned(HANDLE);

// ハンドルの値は処理の中のどのスレッドからでも使える（同期は使う側が持つ）
unsafe impl Send for Owned {}
unsafe impl Sync for Owned {}

impl Owned {
    /// `h` の持ち主になる（無効なハンドルなら None）
    pub(crate) fn new(h: HANDLE) -> Option<Self> {
        (!h.is_invalid()).then_some(Self(h))
    }

    pub(crate) fn raw(&self) -> HANDLE {
        self.0
    }

    /// 引数で子へ渡すハンドルの値
    pub(crate) fn value(&self) -> usize {
        self.0 .0 as usize
    }

    /// パイプのハンドルを `File` にする（読み書きは std の `Read`／`Write`。相手が閉じたら読むと 0 バイト）
    pub(crate) fn into_file(self) -> std::fs::File {
        use std::os::windows::io::FromRawHandle;
        let h = self.0;
        std::mem::forget(self);
        unsafe { std::fs::File::from_raw_handle(h.0 as std::os::windows::io::RawHandle) }
    }

    /// 子へ継がせるか。継がせる間だけ立てる（ほかの処理を立てたときに紛れ込まないため。supervisor）
    pub(crate) fn set_inherit(&self, on: bool) -> windows::core::Result<()> {
        let flags = if on { HANDLE_FLAG_INHERIT } else { HANDLE_FLAGS(0) };
        unsafe { SetHandleInformation(self.0, HANDLE_FLAG_INHERIT.0, flags) }
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// 子が引数で受け取ったハンドル。閉じない（処理が終われば閉じる。確かめに外れた値を閉じると、よそのハンドルを閉じうる）
#[derive(Debug, Clone, Copy)]
pub(crate) struct Borrowed(pub(crate) HANDLE);

unsafe impl Send for Borrowed {}
unsafe impl Sync for Borrowed {}
