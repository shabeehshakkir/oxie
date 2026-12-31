//! Raw dynamic FFI bindings verified against PDFium `chromium/8244` headers
//! (`fpdfview.h`, `fpdf_doc.h`, `fpdf_text.h`).

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals, dead_code)]

use std::ffi::{c_char, c_double, c_float, c_int, c_uint, c_ulong, c_ushort, c_void};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use libloading::Library;
use oxie_core::EngineError;
use crate::lock::ApiLock;

pub type FPDF_DOCUMENT = *mut c_void;
pub type FPDF_PAGE = *mut c_void;
pub type FPDF_BITMAP = *mut c_void;
pub type FPDF_TEXTPAGE = *mut c_void;
pub type FPDF_BOOKMARK = *mut c_void;
pub type FPDF_DEST = *mut c_void;
pub type FPDF_ACTION = *mut c_void;
pub type FPDF_LINK = *mut c_void;
pub type FPDF_PAGELINK = *mut c_void;
pub type FPDF_ANNOTATION = *mut c_void;
pub type FPDF_PAGEOBJECT = *mut c_void;
pub type FPDF_FORMHANDLE = *mut c_void;
pub type FPDF_PATHSEGMENT = *const c_void;
pub type FPDF_ANNOTATION_SUBTYPE = c_int;
pub type FPDFANNOT_COLORTYPE = c_int;
pub type FPDF_BOOL = c_int;
pub type FPDF_DWORD = c_ulong;

pub const FPDF_ERR_SUCCESS: c_ulong = 0;
pub const FPDF_ERR_FILE: c_ulong = 2;
pub const FPDF_ERR_FORMAT: c_ulong = 3;
pub const FPDF_ERR_PASSWORD: c_ulong = 4;
pub const FPDF_ERR_SECURITY: c_ulong = 5;

pub const FPDF_ANNOT: c_int = 0x01;
pub const FPDF_LCD_TEXT: c_int = 0x02;

pub const FPDFBitmap_BGRA: c_int = 4;

pub const PDFACTION_GOTO: c_ulong = 1;
pub const PDFACTION_URI: c_ulong = 3;

pub const FPDF_NO_INCREMENTAL: FPDF_DWORD = 1 << 1;

pub const FPDF_ANNOT_TEXT: FPDF_ANNOTATION_SUBTYPE = 1;
pub const FPDF_ANNOT_LINK: FPDF_ANNOTATION_SUBTYPE = 2;
pub const FPDF_ANNOT_SQUARE: FPDF_ANNOTATION_SUBTYPE = 5;
pub const FPDF_ANNOT_HIGHLIGHT: FPDF_ANNOTATION_SUBTYPE = 9;
pub const FPDF_ANNOT_UNDERLINE: FPDF_ANNOTATION_SUBTYPE = 10;
pub const FPDF_ANNOT_STRIKEOUT: FPDF_ANNOTATION_SUBTYPE = 12;
pub const FPDF_ANNOT_FREETEXT: FPDF_ANNOTATION_SUBTYPE = 3;
pub const FPDF_ANNOT_STAMP: FPDF_ANNOTATION_SUBTYPE = 13;
pub const FPDF_ANNOT_SQUIGGLY: FPDF_ANNOTATION_SUBTYPE = 11;
pub const FPDF_ANNOT_INK: FPDF_ANNOTATION_SUBTYPE = 15;
pub const FPDF_ANNOT_WIDGET: FPDF_ANNOTATION_SUBTYPE = 20;
pub const FPDF_ANNOT_FLAG_PRINT: c_int = 1 << 2;

pub const FPDF_FORMFIELD_PUSHBUTTON: c_int = 1;
pub const FPDF_FORMFIELD_CHECKBOX: c_int = 2;
pub const FPDF_FORMFIELD_RADIOBUTTON: c_int = 3;
pub const FPDF_FORMFIELD_COMBOBOX: c_int = 4;
pub const FPDF_FORMFIELD_LISTBOX: c_int = 5;
pub const FPDF_FORMFIELD_TEXTFIELD: c_int = 6;
pub const FPDF_FORMFLAG_READONLY: c_int = 1 << 0;
pub const FPDF_FORMFLAG_REQUIRED: c_int = 1 << 1;
pub const FPDF_FORMFLAG_TEXT_MULTILINE: c_int = 1 << 12;

pub const FPDF_PAGEOBJ_TEXT: c_int = 1;
pub const FPDF_PAGEOBJ_PATH: c_int = 2;
pub const FPDF_PAGEOBJ_IMAGE: c_int = 3;
pub const FPDF_PAGEOBJ_FORM: c_int = 5;
pub const FPDF_SEGMENT_LINETO: c_int = 0;
pub const FPDF_SEGMENT_BEZIERTO: c_int = 1;
pub const FPDF_SEGMENT_MOVETO: c_int = 2;

pub const FPDFANNOT_COLORTYPE_Color: FPDFANNOT_COLORTYPE = 0;
pub const FPDFANNOT_COLORTYPE_InteriorColor: FPDFANNOT_COLORTYPE = 1;

pub const FPDF_FILLMODE_NONE: c_int = 0;
pub const FPDF_FILLMODE_WINDING: c_int = 2;

pub const FPDF_TEXTRENDERMODE_INVISIBLE: c_int = 3;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct FS_POINTF {
    pub x: c_float,
    pub y: c_float,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct FS_QUADPOINTSF {
    pub x1: c_float,
    pub y1: c_float,
    pub x2: c_float,
    pub y2: c_float,
    pub x3: c_float,
    pub y3: c_float,
    pub x4: c_float,
    pub y4: c_float,
}

#[repr(C)]
pub struct FPDF_FILEWRITE {
    pub version: c_int,
    pub WriteBlock:
        Option<unsafe extern "C" fn(*mut FPDF_FILEWRITE, *const c_void, c_ulong) -> c_int>,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct FPDF_SYSTEMTIME {
    pub wYear: c_ushort,
    pub wMonth: c_ushort,
    pub wDayOfWeek: c_ushort,
    pub wDay: c_ushort,
    pub wHour: c_ushort,
    pub wMinute: c_ushort,
    pub wSecond: c_ushort,
    pub wMilliseconds: c_ushort,
}

#[repr(C)]
pub struct FPDF_FORMFILLINFO {
    pub version: c_int,
    pub Release: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO)>,
    pub FFI_Invalidate: Option<
        unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, FPDF_PAGE, c_double, c_double, c_double, c_double),
    >,
    pub FFI_OutputSelectedRect: Option<
        unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, FPDF_PAGE, c_double, c_double, c_double, c_double),
    >,
    pub FFI_SetCursor: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, c_int)>,
    pub FFI_SetTimer: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, c_int, *const c_void) -> c_int>,
    pub FFI_KillTimer: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, c_int)>,
    pub FFI_GetLocalTime: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO) -> FPDF_SYSTEMTIME>,
    pub FFI_OnChange: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO)>,
    pub FFI_GetPage:
        Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, FPDF_DOCUMENT, c_int) -> FPDF_PAGE>,
    pub FFI_GetCurrentPage:
        Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, FPDF_DOCUMENT) -> FPDF_PAGE>,
    pub FFI_GetRotation: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, FPDF_PAGE) -> c_int>,
    pub FFI_ExecuteNamedAction: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, *const c_char)>,
    pub FFI_SetTextFieldFocus:
        Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, *const c_ushort, FPDF_DWORD, FPDF_BOOL)>,
    pub FFI_DoURIAction: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, *const c_char)>,
    pub FFI_DoGoToAction:
        Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, c_int, c_int, *mut c_float, c_int)>,
    pub m_pJsPlatform: *mut c_void,
    pub xfa_disabled: FPDF_BOOL,
    pub FFI_DisplayCaret: *const c_void,
    pub FFI_GetCurrentPageIndex: *const c_void,
    pub FFI_SetCurrentPage: *const c_void,
    pub FFI_GotoURL: *const c_void,
    pub FFI_GetPageViewRect: *const c_void,
    pub FFI_PageEvent: *const c_void,
    pub FFI_PopupMenu: *const c_void,
    pub FFI_OpenFile: *const c_void,
    pub FFI_EmailTo: *const c_void,
    pub FFI_UploadTo: *const c_void,
    pub FFI_GetPlatform: *const c_void,
    pub FFI_GetLanguage: *const c_void,
    pub FFI_DownloadFromURL: *const c_void,
    pub FFI_PostRequestURL: *const c_void,
    pub FFI_PutRequestURL: *const c_void,
    pub FFI_OnFocusChange: *const c_void,
    pub FFI_DoURIActionWithKeyboardModifier: *const c_void,
}

unsafe extern "C" fn ffi_invalidate_noop(
    _: *mut FPDF_FORMFILLINFO,
    _: FPDF_PAGE,
    _: c_double,
    _: c_double,
    _: c_double,
    _: c_double,
) {
}
unsafe extern "C" fn ffi_set_cursor_noop(_: *mut FPDF_FORMFILLINFO, _: c_int) {}
unsafe extern "C" fn ffi_set_timer_noop(
    _: *mut FPDF_FORMFILLINFO,
    _: c_int,
    _: *const c_void,
) -> c_int {
    0
}
unsafe extern "C" fn ffi_kill_timer_noop(_: *mut FPDF_FORMFILLINFO, _: c_int) {}
unsafe extern "C" fn ffi_get_local_time_noop(_: *mut FPDF_FORMFILLINFO) -> FPDF_SYSTEMTIME {
    FPDF_SYSTEMTIME::default()
}
unsafe extern "C" fn ffi_get_page_noop(
    _: *mut FPDF_FORMFILLINFO,
    _: FPDF_DOCUMENT,
    _: c_int,
) -> FPDF_PAGE {
    std::ptr::null_mut()
}
unsafe extern "C" fn ffi_get_current_page_noop(
    _: *mut FPDF_FORMFILLINFO,
    _: FPDF_DOCUMENT,
) -> FPDF_PAGE {
    std::ptr::null_mut()
}
unsafe extern "C" fn ffi_get_rotation_noop(_: *mut FPDF_FORMFILLINFO, _: FPDF_PAGE) -> c_int {
    0
}

impl FPDF_FORMFILLINFO {
    pub fn new_v1() -> Self {
        Self {
            version: 1,
            Release: None,
            FFI_Invalidate: Some(ffi_invalidate_noop),
            FFI_OutputSelectedRect: None,
            FFI_SetCursor: Some(ffi_set_cursor_noop),
            FFI_SetTimer: Some(ffi_set_timer_noop),
            FFI_KillTimer: Some(ffi_kill_timer_noop),
            FFI_GetLocalTime: Some(ffi_get_local_time_noop),
            FFI_OnChange: None,
            FFI_GetPage: Some(ffi_get_page_noop),
            FFI_GetCurrentPage: Some(ffi_get_current_page_noop),
            FFI_GetRotation: Some(ffi_get_rotation_noop),
            FFI_ExecuteNamedAction: None,
            FFI_SetTextFieldFocus: None,
            FFI_DoURIAction: None,
            FFI_DoGoToAction: None,
            m_pJsPlatform: std::ptr::null_mut(),
            xfa_disabled: 1,
            FFI_DisplayCaret: std::ptr::null(),
            FFI_GetCurrentPageIndex: std::ptr::null(),
            FFI_SetCurrentPage: std::ptr::null(),
            FFI_GotoURL: std::ptr::null(),
            FFI_GetPageViewRect: std::ptr::null(),
            FFI_PageEvent: std::ptr::null(),
            FFI_PopupMenu: std::ptr::null(),
            FFI_OpenFile: std::ptr::null(),
            FFI_EmailTo: std::ptr::null(),
            FFI_UploadTo: std::ptr::null(),
            FFI_GetPlatform: std::ptr::null(),
            FFI_GetLanguage: std::ptr::null(),
            FFI_DownloadFromURL: std::ptr::null(),
            FFI_PostRequestURL: std::ptr::null(),
            FFI_PutRequestURL: std::ptr::null(),
            FFI_OnFocusChange: std::ptr::null(),
            FFI_DoURIActionWithKeyboardModifier: std::ptr::null(),
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct FPDF_LIBRARY_CONFIG {
    pub version: c_int,
    pub m_pUserFontPaths: *const *const c_char,
    pub m_pIsolate: *mut c_void,
    pub m_v8EmbedderSlot: c_uint,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct FS_MATRIX {
    pub a: c_float,
    pub b: c_float,
    pub c: c_float,
    pub d: c_float,
    pub e: c_float,
    pub f: c_float,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct FS_RECTF {
    pub left: c_float,
    pub top: c_float,
    pub right: c_float,
    pub bottom: c_float,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct FS_SIZEF {
    pub width: c_float,
    pub height: c_float,
}

pub struct PdfiumFns {
    pub FPDF_InitLibraryWithConfig: unsafe extern "C" fn(*const FPDF_LIBRARY_CONFIG),
    pub FPDF_DestroyLibrary: unsafe extern "C" fn(),
    pub FPDF_LoadMemDocument64:
        unsafe extern "C" fn(*const c_void, usize, *const c_char) -> FPDF_DOCUMENT,
    pub FPDF_CloseDocument: unsafe extern "C" fn(FPDF_DOCUMENT),
    pub FPDF_GetLastError: unsafe extern "C" fn() -> c_ulong,
    pub FPDF_GetPageCount: unsafe extern "C" fn(FPDF_DOCUMENT) -> c_int,
    pub FPDF_GetPageSizeByIndexF:
        unsafe extern "C" fn(FPDF_DOCUMENT, c_int, *mut FS_SIZEF) -> FPDF_BOOL,
    pub FPDF_GetPageBoundingBox: unsafe extern "C" fn(FPDF_PAGE, *mut FS_RECTF) -> FPDF_BOOL,
    pub FPDF_LoadPage: unsafe extern "C" fn(FPDF_DOCUMENT, c_int) -> FPDF_PAGE,
    pub FPDF_ClosePage: unsafe extern "C" fn(FPDF_PAGE),
    pub FPDF_GetPageLabel: unsafe extern "C" fn(FPDF_DOCUMENT, c_int, *mut c_void, c_ulong) -> c_ulong,
    pub FPDF_GetMetaText:
        unsafe extern "C" fn(FPDF_DOCUMENT, *const c_char, *mut c_void, c_ulong) -> c_ulong,

    pub FPDFBitmap_CreateEx:
        unsafe extern "C" fn(c_int, c_int, c_int, *mut c_void, c_int) -> FPDF_BITMAP,
    pub FPDFBitmap_FillRect:
        unsafe extern "C" fn(FPDF_BITMAP, c_int, c_int, c_int, c_int, FPDF_DWORD) -> FPDF_BOOL,
    pub FPDFBitmap_Destroy: unsafe extern "C" fn(FPDF_BITMAP),
    pub FPDF_RenderPageBitmap:
        unsafe extern "C" fn(FPDF_BITMAP, FPDF_PAGE, c_int, c_int, c_int, c_int, c_int, c_int),
    pub FPDF_RenderPageBitmapWithMatrix: unsafe extern "C" fn(
        FPDF_BITMAP,
        FPDF_PAGE,
        *const FS_MATRIX,
        *const FS_RECTF,
        c_int,
    ),
    pub FPDF_FFLDraw: unsafe extern "C" fn(
        FPDF_FORMHANDLE,
        FPDF_BITMAP,
        FPDF_PAGE,
        c_int,
        c_int,
        c_int,
        c_int,
        c_int,
        c_int,
    ),

    pub FPDFBookmark_GetFirstChild:
        unsafe extern "C" fn(FPDF_DOCUMENT, FPDF_BOOKMARK) -> FPDF_BOOKMARK,
    pub FPDFBookmark_GetNextSibling:
        unsafe extern "C" fn(FPDF_DOCUMENT, FPDF_BOOKMARK) -> FPDF_BOOKMARK,
    pub FPDFBookmark_GetTitle:
        unsafe extern "C" fn(FPDF_BOOKMARK, *mut c_void, c_ulong) -> c_ulong,
    pub FPDFBookmark_GetDest: unsafe extern "C" fn(FPDF_DOCUMENT, FPDF_BOOKMARK) -> FPDF_DEST,
    pub FPDFBookmark_GetAction: unsafe extern "C" fn(FPDF_BOOKMARK) -> FPDF_ACTION,

    pub FPDFAction_GetType: unsafe extern "C" fn(FPDF_ACTION) -> c_ulong,
    pub FPDFAction_GetDest: unsafe extern "C" fn(FPDF_DOCUMENT, FPDF_ACTION) -> FPDF_DEST,
    pub FPDFAction_GetURIPath:
        unsafe extern "C" fn(FPDF_DOCUMENT, FPDF_ACTION, *mut c_void, c_ulong) -> c_ulong,
    pub FPDFDest_GetDestPageIndex: unsafe extern "C" fn(FPDF_DOCUMENT, FPDF_DEST) -> c_int,
    pub FPDFDest_GetView: unsafe extern "C" fn(FPDF_DEST, *mut c_ulong, *mut f32) -> c_ulong,
    pub FPDFDest_GetLocationInPage: unsafe extern "C" fn(
        FPDF_DEST,
        *mut FPDF_BOOL,
        *mut FPDF_BOOL,
        *mut FPDF_BOOL,
        *mut f32,
        *mut f32,
        *mut f32,
    ) -> FPDF_BOOL,

    pub FPDFText_LoadPage: unsafe extern "C" fn(FPDF_PAGE) -> FPDF_TEXTPAGE,
    pub FPDFText_ClosePage: unsafe extern "C" fn(FPDF_TEXTPAGE),
    pub FPDFText_CountChars: unsafe extern "C" fn(FPDF_TEXTPAGE) -> c_int,
    pub FPDFText_GetUnicode: unsafe extern "C" fn(FPDF_TEXTPAGE, c_int) -> c_uint,
    pub FPDFText_GetFontSize: unsafe extern "C" fn(FPDF_TEXTPAGE, c_int) -> c_double,
    pub FPDFText_GetFontWeight: unsafe extern "C" fn(FPDF_TEXTPAGE, c_int) -> c_int,
    pub FPDFText_GetFontInfo:
        unsafe extern "C" fn(FPDF_TEXTPAGE, c_int, *mut c_void, c_ulong, *mut c_int) -> c_ulong,
    pub FPDFText_GetFillColor: unsafe extern "C" fn(
        FPDF_TEXTPAGE,
        c_int,
        *mut c_uint,
        *mut c_uint,
        *mut c_uint,
        *mut c_uint,
    ) -> FPDF_BOOL,
    pub FPDFText_GetTextObject: unsafe extern "C" fn(FPDF_TEXTPAGE, c_int) -> FPDF_PAGEOBJECT,
    pub FPDFText_GetMatrix: unsafe extern "C" fn(FPDF_TEXTPAGE, c_int, *mut FS_MATRIX) -> FPDF_BOOL,
    pub FPDFText_GetCharOrigin:
        unsafe extern "C" fn(FPDF_TEXTPAGE, c_int, *mut c_double, *mut c_double) -> FPDF_BOOL,
    pub FPDFPage_Flatten: unsafe extern "C" fn(FPDF_PAGE, c_int) -> c_int,
    pub FPDFText_IsHyphen: unsafe extern "C" fn(FPDF_TEXTPAGE, c_int) -> c_int,
    pub FPDFText_IsGenerated: unsafe extern "C" fn(FPDF_TEXTPAGE, c_int) -> c_int,
    pub FPDFText_GetLooseCharBox:
        unsafe extern "C" fn(FPDF_TEXTPAGE, c_int, *mut FS_RECTF) -> FPDF_BOOL,
    pub FPDFText_GetCharBox: unsafe extern "C" fn(
        FPDF_TEXTPAGE,
        c_int,
        *mut c_double,
        *mut c_double,
        *mut c_double,
        *mut c_double,
    ) -> FPDF_BOOL,

    pub FPDFLink_LoadWebLinks: unsafe extern "C" fn(FPDF_TEXTPAGE) -> FPDF_PAGELINK,
    pub FPDFLink_CountWebLinks: unsafe extern "C" fn(FPDF_PAGELINK) -> c_int,
    pub FPDFLink_GetURL:
        unsafe extern "C" fn(FPDF_PAGELINK, c_int, *mut c_ushort, c_int) -> c_int,
    pub FPDFLink_CountRects: unsafe extern "C" fn(FPDF_PAGELINK, c_int) -> c_int,
    pub FPDFLink_GetRect: unsafe extern "C" fn(
        FPDF_PAGELINK,
        c_int,
        c_int,
        *mut c_double,
        *mut c_double,
        *mut c_double,
        *mut c_double,
    ) -> FPDF_BOOL,
    pub FPDFLink_CloseWebLinks: unsafe extern "C" fn(FPDF_PAGELINK),

    pub FPDFLink_Enumerate:
        unsafe extern "C" fn(FPDF_PAGE, *mut c_int, *mut FPDF_LINK) -> FPDF_BOOL,
    pub FPDFLink_GetAnnotRect: unsafe extern "C" fn(FPDF_LINK, *mut FS_RECTF) -> FPDF_BOOL,
    pub FPDFLink_GetDest: unsafe extern "C" fn(FPDF_DOCUMENT, FPDF_LINK) -> FPDF_DEST,
    pub FPDFLink_GetAction: unsafe extern "C" fn(FPDF_LINK) -> FPDF_ACTION,

    // Editing, annotations, page organization, and saving.
    pub FPDF_CreateNewDocument: unsafe extern "C" fn() -> FPDF_DOCUMENT,
    pub FPDF_SaveAsCopy:
        unsafe extern "C" fn(FPDF_DOCUMENT, *mut FPDF_FILEWRITE, FPDF_DWORD) -> FPDF_BOOL,
    pub FPDF_ImportPagesByIndex: unsafe extern "C" fn(
        FPDF_DOCUMENT,
        FPDF_DOCUMENT,
        *const c_int,
        c_ulong,
        c_int,
    ) -> FPDF_BOOL,
    pub FPDFPage_New: unsafe extern "C" fn(FPDF_DOCUMENT, c_int, c_double, c_double) -> FPDF_PAGE,
    pub FPDFPage_Delete: unsafe extern "C" fn(FPDF_DOCUMENT, c_int),
    pub FPDF_MovePages:
        unsafe extern "C" fn(FPDF_DOCUMENT, *const c_int, c_ulong, c_int) -> FPDF_BOOL,
    pub FPDFPage_GetRotation: unsafe extern "C" fn(FPDF_PAGE) -> c_int,
    pub FPDFPage_SetRotation: unsafe extern "C" fn(FPDF_PAGE, c_int),
    pub FPDFPage_GetMediaBox: unsafe extern "C" fn(
        FPDF_PAGE,
        *mut c_float,
        *mut c_float,
        *mut c_float,
        *mut c_float,
    ) -> FPDF_BOOL,
    pub FPDFPage_GetCropBox: unsafe extern "C" fn(
        FPDF_PAGE,
        *mut c_float,
        *mut c_float,
        *mut c_float,
        *mut c_float,
    ) -> FPDF_BOOL,
    pub FPDFPage_SetCropBox:
        unsafe extern "C" fn(FPDF_PAGE, c_float, c_float, c_float, c_float),

    pub FPDFPage_CreateAnnot:
        unsafe extern "C" fn(FPDF_PAGE, FPDF_ANNOTATION_SUBTYPE) -> FPDF_ANNOTATION,
    pub FPDFPage_GetAnnotCount: unsafe extern "C" fn(FPDF_PAGE) -> c_int,
    pub FPDFPage_GetAnnot: unsafe extern "C" fn(FPDF_PAGE, c_int) -> FPDF_ANNOTATION,
    pub FPDFPage_CloseAnnot: unsafe extern "C" fn(FPDF_ANNOTATION),
    pub FPDFPage_RemoveAnnot: unsafe extern "C" fn(FPDF_PAGE, c_int) -> FPDF_BOOL,
    pub FPDFAnnot_GetStringValue: unsafe extern "C" fn(
        FPDF_ANNOTATION,
        *const c_char,
        *mut c_ushort,
        c_ulong,
    ) -> c_ulong,
    pub FPDFAnnot_GetLink: unsafe extern "C" fn(FPDF_ANNOTATION) -> FPDF_LINK,
    pub FPDFAnnot_GetSubtype: unsafe extern "C" fn(FPDF_ANNOTATION) -> FPDF_ANNOTATION_SUBTYPE,
    pub FPDFAnnot_SetColor: unsafe extern "C" fn(
        FPDF_ANNOTATION,
        FPDFANNOT_COLORTYPE,
        c_uint,
        c_uint,
        c_uint,
        c_uint,
    ) -> FPDF_BOOL,
    pub FPDFAnnot_SetRect: unsafe extern "C" fn(FPDF_ANNOTATION, *const FS_RECTF) -> FPDF_BOOL,
    pub FPDFAnnot_GetColor: unsafe extern "C" fn(
        FPDF_ANNOTATION,
        FPDFANNOT_COLORTYPE,
        *mut c_uint,
        *mut c_uint,
        *mut c_uint,
        *mut c_uint,
    ) -> FPDF_BOOL,
    pub FPDFAnnot_GetAP:
        unsafe extern "C" fn(FPDF_ANNOTATION, c_int, *mut c_ushort, c_ulong) -> c_ulong,
    pub FPDFAnnot_SetAP:
        unsafe extern "C" fn(FPDF_ANNOTATION, c_int, *const c_ushort) -> FPDF_BOOL,
    pub FPDFAnnot_CountAttachmentPoints: unsafe extern "C" fn(FPDF_ANNOTATION) -> usize,
    pub FPDFAnnot_GetAttachmentPoints:
        unsafe extern "C" fn(FPDF_ANNOTATION, usize, *mut FS_QUADPOINTSF) -> FPDF_BOOL,
    pub FPDFAnnot_GetRect: unsafe extern "C" fn(FPDF_ANNOTATION, *mut FS_RECTF) -> FPDF_BOOL,
    pub FPDFAnnot_AppendAttachmentPoints:
        unsafe extern "C" fn(FPDF_ANNOTATION, *const FS_QUADPOINTSF) -> FPDF_BOOL,
    pub FPDFAnnot_AppendObject:
        unsafe extern "C" fn(FPDF_ANNOTATION, FPDF_PAGEOBJECT) -> FPDF_BOOL,
    pub FPDFAnnot_AddInkStroke:
        unsafe extern "C" fn(FPDF_ANNOTATION, *const FS_POINTF, usize) -> c_int,
    pub FPDFAnnot_SetBorder:
        unsafe extern "C" fn(FPDF_ANNOTATION, c_float, c_float, c_float) -> FPDF_BOOL,
    pub FPDFAnnot_SetStringValue:
        unsafe extern "C" fn(FPDF_ANNOTATION, *const c_char, *const c_ushort) -> FPDF_BOOL,
    pub FPDFAnnot_SetFlags: unsafe extern "C" fn(FPDF_ANNOTATION, c_int) -> FPDF_BOOL,

    pub FPDFPageObj_NewTextObj:
        unsafe extern "C" fn(FPDF_DOCUMENT, *const c_char, c_float) -> FPDF_PAGEOBJECT,
    pub FPDFText_SetText: unsafe extern "C" fn(FPDF_PAGEOBJECT, *const c_ushort) -> FPDF_BOOL,
    pub FPDFTextObj_SetTextRenderMode:
        unsafe extern "C" fn(FPDF_PAGEOBJECT, c_int) -> FPDF_BOOL,
    pub FPDFPageObj_CreateNewRect:
        unsafe extern "C" fn(c_float, c_float, c_float, c_float) -> FPDF_PAGEOBJECT,
    pub FPDFPageObj_SetFillColor:
        unsafe extern "C" fn(FPDF_PAGEOBJECT, c_uint, c_uint, c_uint, c_uint) -> FPDF_BOOL,
    pub FPDFPageObj_SetStrokeColor:
        unsafe extern "C" fn(FPDF_PAGEOBJECT, c_uint, c_uint, c_uint, c_uint) -> FPDF_BOOL,
    pub FPDFPageObj_SetStrokeWidth: unsafe extern "C" fn(FPDF_PAGEOBJECT, c_float) -> FPDF_BOOL,
    pub FPDFPageObj_SetBlendMode: unsafe extern "C" fn(FPDF_PAGEOBJECT, *const c_char),
    pub FPDFPageObj_SetLineCap: unsafe extern "C" fn(FPDF_PAGEOBJECT, c_int) -> FPDF_BOOL,
    pub FPDFPageObj_SetLineJoin: unsafe extern "C" fn(FPDF_PAGEOBJECT, c_int) -> FPDF_BOOL,
    pub FPDFPageObj_SetDashArray:
        unsafe extern "C" fn(FPDF_PAGEOBJECT, *const c_float, usize, c_float) -> FPDF_BOOL,
    pub FPDFPageObj_TransformF:
        unsafe extern "C" fn(FPDF_PAGEOBJECT, *const FS_MATRIX) -> FPDF_BOOL,
    pub FPDFPageObj_Destroy: unsafe extern "C" fn(FPDF_PAGEOBJECT),
    pub FPDFPath_SetDrawMode: unsafe extern "C" fn(FPDF_PAGEOBJECT, c_int, FPDF_BOOL) -> FPDF_BOOL,
    pub FPDFPage_InsertObject: unsafe extern "C" fn(FPDF_PAGE, FPDF_PAGEOBJECT) -> FPDF_BOOL,
    pub FPDFPage_GenerateContent: unsafe extern "C" fn(FPDF_PAGE) -> FPDF_BOOL,

    // Form filling, widget inspection, and vector path grid inspection.
    pub FPDFDOC_InitFormFillEnvironment:
        unsafe extern "C" fn(FPDF_DOCUMENT, *mut FPDF_FORMFILLINFO) -> FPDF_FORMHANDLE,
    pub FPDFDOC_ExitFormFillEnvironment: unsafe extern "C" fn(FPDF_FORMHANDLE),
    pub FORM_OnAfterLoadPage: unsafe extern "C" fn(FPDF_PAGE, FPDF_FORMHANDLE),
    pub FORM_OnBeforeClosePage: unsafe extern "C" fn(FPDF_PAGE, FPDF_FORMHANDLE),
    pub FORM_OnLButtonDown:
        unsafe extern "C" fn(FPDF_FORMHANDLE, FPDF_PAGE, c_int, c_double, c_double) -> FPDF_BOOL,
    pub FORM_OnLButtonUp:
        unsafe extern "C" fn(FPDF_FORMHANDLE, FPDF_PAGE, c_int, c_double, c_double) -> FPDF_BOOL,
    pub FORM_SelectAllText: unsafe extern "C" fn(FPDF_FORMHANDLE, FPDF_PAGE) -> FPDF_BOOL,
    pub FORM_ReplaceSelection: unsafe extern "C" fn(FPDF_FORMHANDLE, FPDF_PAGE, *const c_ushort),
    pub FORM_SetIndexSelected:
        unsafe extern "C" fn(FPDF_FORMHANDLE, FPDF_PAGE, c_int, FPDF_BOOL) -> FPDF_BOOL,
    pub FORM_ForceToKillFocus: unsafe extern "C" fn(FPDF_FORMHANDLE) -> FPDF_BOOL,

    pub FPDFAnnot_GetFormFieldType:
        unsafe extern "C" fn(FPDF_FORMHANDLE, FPDF_ANNOTATION) -> c_int,
    pub FPDFAnnot_GetFormFieldName:
        unsafe extern "C" fn(FPDF_FORMHANDLE, FPDF_ANNOTATION, *mut c_ushort, c_ulong) -> c_ulong,
    pub FPDFAnnot_GetFormFieldValue:
        unsafe extern "C" fn(FPDF_FORMHANDLE, FPDF_ANNOTATION, *mut c_ushort, c_ulong) -> c_ulong,
    pub FPDFAnnot_GetFormFieldFlags:
        unsafe extern "C" fn(FPDF_FORMHANDLE, FPDF_ANNOTATION) -> c_int,
    pub FPDFAnnot_IsChecked: unsafe extern "C" fn(FPDF_FORMHANDLE, FPDF_ANNOTATION) -> FPDF_BOOL,
    pub FPDFAnnot_GetOptionCount:
        unsafe extern "C" fn(FPDF_FORMHANDLE, FPDF_ANNOTATION) -> c_int,
    pub FPDFAnnot_GetOptionLabel: unsafe extern "C" fn(
        FPDF_FORMHANDLE,
        FPDF_ANNOTATION,
        c_int,
        *mut c_ushort,
        c_ulong,
    ) -> c_ulong,
    pub FPDFAnnot_IsOptionSelected:
        unsafe extern "C" fn(FPDF_FORMHANDLE, FPDF_ANNOTATION, c_int) -> FPDF_BOOL,
    pub FPDFAnnot_GetFontSize:
        unsafe extern "C" fn(FPDF_FORMHANDLE, FPDF_ANNOTATION, *mut c_float) -> FPDF_BOOL,

    pub FPDFPage_CountObjects: unsafe extern "C" fn(FPDF_PAGE) -> c_int,
    pub FPDFPage_GetObject: unsafe extern "C" fn(FPDF_PAGE, c_int) -> FPDF_PAGEOBJECT,
    pub FPDFPage_RemoveObject: unsafe extern "C" fn(FPDF_PAGE, FPDF_PAGEOBJECT) -> FPDF_BOOL,
    pub FPDFPageObj_GetType: unsafe extern "C" fn(FPDF_PAGEOBJECT) -> c_int,
    pub FPDFTextObj_GetFont: unsafe extern "C" fn(FPDF_PAGEOBJECT) -> *mut c_void,
    pub FPDFFont_GetBaseFontName: unsafe extern "C" fn(*mut c_void, *mut c_char, usize) -> usize,
    pub FPDFText_LoadStandardFont: unsafe extern "C" fn(FPDF_DOCUMENT, *const c_char) -> *mut c_void,
    pub FPDFFont_GetGlyphWidth: unsafe extern "C" fn(*mut c_void, u32, c_float, *mut c_float) -> FPDF_BOOL,
    pub FPDFFont_Close: unsafe extern "C" fn(*mut c_void),
    pub FPDFFont_GetWeight: unsafe extern "C" fn(*mut c_void) -> c_int,
    pub FPDFPageObj_GetBounds: unsafe extern "C" fn(
        FPDF_PAGEOBJECT,
        *mut c_float,
        *mut c_float,
        *mut c_float,
        *mut c_float,
    ) -> FPDF_BOOL,
    pub FPDFPageObj_NewImageObj: unsafe extern "C" fn(FPDF_DOCUMENT) -> FPDF_PAGEOBJECT,
    pub FPDFImageObj_SetBitmap:
        unsafe extern "C" fn(*mut FPDF_PAGE, c_int, FPDF_PAGEOBJECT, FPDF_BITMAP) -> FPDF_BOOL,
    pub FPDFImageObj_SetMatrix: unsafe extern "C" fn(
        FPDF_PAGEOBJECT,
        c_double,
        c_double,
        c_double,
        c_double,
        c_double,
        c_double,
    ) -> FPDF_BOOL,
    pub FPDFImageObj_GetImagePixelSize:
        unsafe extern "C" fn(FPDF_PAGEOBJECT, *mut c_uint, *mut c_uint) -> FPDF_BOOL,
    pub FPDFPageObj_GetMatrix: unsafe extern "C" fn(FPDF_PAGEOBJECT, *mut FS_MATRIX) -> FPDF_BOOL,
    pub FPDFPageObj_GetFillColor: unsafe extern "C" fn(
        FPDF_PAGEOBJECT,
        *mut c_uint,
        *mut c_uint,
        *mut c_uint,
        *mut c_uint,
    ) -> FPDF_BOOL,
    pub FPDFFormObj_CountObjects: unsafe extern "C" fn(FPDF_PAGEOBJECT) -> c_int,
    pub FPDFFormObj_GetObject: unsafe extern "C" fn(FPDF_PAGEOBJECT, c_ulong) -> FPDF_PAGEOBJECT,
    pub FPDFPageObj_CreateNewPath: unsafe extern "C" fn(c_float, c_float) -> FPDF_PAGEOBJECT,
    pub FPDFPath_MoveTo: unsafe extern "C" fn(FPDF_PAGEOBJECT, c_float, c_float) -> FPDF_BOOL,
    pub FPDFPath_LineTo: unsafe extern "C" fn(FPDF_PAGEOBJECT, c_float, c_float) -> FPDF_BOOL,
    pub FPDFPath_BezierTo: unsafe extern "C" fn(
        FPDF_PAGEOBJECT,
        c_float,
        c_float,
        c_float,
        c_float,
        c_float,
        c_float,
    ) -> FPDF_BOOL,
    pub FPDFPath_Close: unsafe extern "C" fn(FPDF_PAGEOBJECT) -> FPDF_BOOL,
    pub FPDFPath_GetDrawMode:
        unsafe extern "C" fn(FPDF_PAGEOBJECT, *mut c_int, *mut FPDF_BOOL) -> FPDF_BOOL,
    pub FPDFPath_CountSegments: unsafe extern "C" fn(FPDF_PAGEOBJECT) -> c_int,
    pub FPDFPath_GetPathSegment: unsafe extern "C" fn(FPDF_PAGEOBJECT, c_int) -> FPDF_PATHSEGMENT,
    pub FPDFPageObj_GetClipPath: unsafe extern "C" fn(FPDF_PAGEOBJECT) -> *mut c_void,
    pub FPDFClipPath_CountPaths: unsafe extern "C" fn(*mut c_void) -> c_int,
    pub FPDFClipPath_CountPathSegments: unsafe extern "C" fn(*mut c_void, c_int) -> c_int,
    pub FPDFClipPath_GetPathSegment: unsafe extern "C" fn(*mut c_void, c_int, c_int) -> FPDF_PATHSEGMENT,
    pub FPDFPathSegment_GetPoint:
        unsafe extern "C" fn(FPDF_PATHSEGMENT, *mut c_float, *mut c_float) -> FPDF_BOOL,
    pub FPDFPathSegment_GetType: unsafe extern "C" fn(FPDF_PATHSEGMENT) -> c_int,
    pub FPDFPathSegment_GetClose: unsafe extern "C" fn(FPDF_PATHSEGMENT) -> FPDF_BOOL,
}

/// Process-wide loaded PDFium dynamic library.
///
/// PDFium itself is not thread-safe. Any caller invoking `fns` directly must hold
/// `guard` or ensure single-threaded serialized access across the entire process.
pub struct PdfiumLib {
    _library: Library,
    pub fns: PdfiumFns,
    /// Global serialization lock protecting PDFium's non-thread-safe internals
    /// when multiple document tabs or tests exist in the same process.
    pub api_lock: ApiLock,
}

// SAFETY: Every call into PDFium is serialized via `api_lock`.
unsafe impl Send for PdfiumLib {}
unsafe impl Sync for PdfiumLib {}

static GLOBAL_LIB: OnceLock<Arc<PdfiumLib>> = OnceLock::new();
static INIT_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

impl PdfiumLib {
    pub fn load_default() -> Result<Arc<Self>, EngineError> {
        if let Some(existing) = GLOBAL_LIB.get() {
            return Ok(Arc::clone(existing));
        }
        let candidates = candidate_paths();
        let mut errors = Vec::new();
        for path in &candidates {
            if path.is_file() {
                match Self::load_from_path(path) {
                    Ok(lib) => return Ok(lib),
                    Err(err) => errors.push(format!("{}: {err}", path.display())),
                }
            }
        }
        let searched = candidates
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        Err(EngineError::Library(format!(
            "could not load libpdfium.dylib (searched: {searched}; errors: {})",
            errors.join("; ")
        )))
    }

    pub fn load_from_path(path: &Path) -> Result<Arc<Self>, EngineError> {
        let _init_guard = INIT_LOCK.lock();
        if let Some(existing) = GLOBAL_LIB.get() {
            return Ok(Arc::clone(existing));
        }

        // SAFETY: Loading a verified PDFium shared library path supplied by our bundle/env.
        let library = unsafe { Library::new(path) }
            .map_err(|e| EngineError::Library(format!("dlopen {} failed: {e}", path.display())))?;

        macro_rules! sym {
            ($name:ident) => {{
                let bytes = concat!(stringify!($name), "\0").as_bytes();
                // SAFETY: Symbol signature matches PDFium chromium/8244 headers.
                let s: libloading::Symbol<_> = unsafe { library.get(bytes) }.map_err(|e| {
                    EngineError::Library(format!("missing symbol {}: {e}", stringify!($name)))
                })?;
                *s
            }};
        }

        let fns = PdfiumFns {
            FPDF_InitLibraryWithConfig: sym!(FPDF_InitLibraryWithConfig),
            FPDF_DestroyLibrary: sym!(FPDF_DestroyLibrary),
            FPDF_LoadMemDocument64: sym!(FPDF_LoadMemDocument64),
            FPDF_CloseDocument: sym!(FPDF_CloseDocument),
            FPDF_GetLastError: sym!(FPDF_GetLastError),
            FPDF_GetPageCount: sym!(FPDF_GetPageCount),
            FPDF_GetPageSizeByIndexF: sym!(FPDF_GetPageSizeByIndexF),
            FPDF_GetPageBoundingBox: sym!(FPDF_GetPageBoundingBox),
            FPDF_LoadPage: sym!(FPDF_LoadPage),
            FPDF_ClosePage: sym!(FPDF_ClosePage),
            FPDF_GetPageLabel: sym!(FPDF_GetPageLabel),
            FPDF_GetMetaText: sym!(FPDF_GetMetaText),
            FPDFBitmap_CreateEx: sym!(FPDFBitmap_CreateEx),
            FPDFBitmap_FillRect: sym!(FPDFBitmap_FillRect),
            FPDFBitmap_Destroy: sym!(FPDFBitmap_Destroy),
            FPDF_RenderPageBitmap: sym!(FPDF_RenderPageBitmap),
            FPDF_RenderPageBitmapWithMatrix: sym!(FPDF_RenderPageBitmapWithMatrix),
            FPDF_FFLDraw: sym!(FPDF_FFLDraw),
            FPDFBookmark_GetFirstChild: sym!(FPDFBookmark_GetFirstChild),
            FPDFBookmark_GetNextSibling: sym!(FPDFBookmark_GetNextSibling),
            FPDFBookmark_GetTitle: sym!(FPDFBookmark_GetTitle),
            FPDFBookmark_GetDest: sym!(FPDFBookmark_GetDest),
            FPDFBookmark_GetAction: sym!(FPDFBookmark_GetAction),
            FPDFAction_GetType: sym!(FPDFAction_GetType),
            FPDFAction_GetDest: sym!(FPDFAction_GetDest),
            FPDFAction_GetURIPath: sym!(FPDFAction_GetURIPath),
            FPDFDest_GetDestPageIndex: sym!(FPDFDest_GetDestPageIndex),
            FPDFDest_GetView: sym!(FPDFDest_GetView),
            FPDFDest_GetLocationInPage: sym!(FPDFDest_GetLocationInPage),
            FPDFText_LoadPage: sym!(FPDFText_LoadPage),
            FPDFText_ClosePage: sym!(FPDFText_ClosePage),
            FPDFText_CountChars: sym!(FPDFText_CountChars),
            FPDFText_GetUnicode: sym!(FPDFText_GetUnicode),
            FPDFText_GetFontSize: sym!(FPDFText_GetFontSize),
            FPDFText_GetFontWeight: sym!(FPDFText_GetFontWeight),
            FPDFText_GetFontInfo: sym!(FPDFText_GetFontInfo),
            FPDFText_GetFillColor: sym!(FPDFText_GetFillColor),
            FPDFText_GetTextObject: sym!(FPDFText_GetTextObject),
            FPDFText_GetMatrix: sym!(FPDFText_GetMatrix),
            FPDFText_GetCharOrigin: sym!(FPDFText_GetCharOrigin),
            FPDFPage_Flatten: sym!(FPDFPage_Flatten),
            FPDFText_IsHyphen: sym!(FPDFText_IsHyphen),
            FPDFText_IsGenerated: sym!(FPDFText_IsGenerated),
            FPDFText_GetLooseCharBox: sym!(FPDFText_GetLooseCharBox),
            FPDFText_GetCharBox: sym!(FPDFText_GetCharBox),
            FPDFLink_LoadWebLinks: sym!(FPDFLink_LoadWebLinks),
            FPDFLink_CountWebLinks: sym!(FPDFLink_CountWebLinks),
            FPDFLink_GetURL: sym!(FPDFLink_GetURL),
            FPDFLink_CountRects: sym!(FPDFLink_CountRects),
            FPDFLink_GetRect: sym!(FPDFLink_GetRect),
            FPDFLink_CloseWebLinks: sym!(FPDFLink_CloseWebLinks),
            FPDFLink_Enumerate: sym!(FPDFLink_Enumerate),
            FPDFLink_GetAnnotRect: sym!(FPDFLink_GetAnnotRect),
            FPDFLink_GetDest: sym!(FPDFLink_GetDest),
            FPDFLink_GetAction: sym!(FPDFLink_GetAction),
            FPDF_CreateNewDocument: sym!(FPDF_CreateNewDocument),
            FPDF_SaveAsCopy: sym!(FPDF_SaveAsCopy),
            FPDF_ImportPagesByIndex: sym!(FPDF_ImportPagesByIndex),
            FPDFPage_New: sym!(FPDFPage_New),
            FPDFPage_Delete: sym!(FPDFPage_Delete),
            FPDF_MovePages: sym!(FPDF_MovePages),
            FPDFPage_GetRotation: sym!(FPDFPage_GetRotation),
            FPDFPage_SetRotation: sym!(FPDFPage_SetRotation),
            FPDFPage_GetMediaBox: sym!(FPDFPage_GetMediaBox),
            FPDFPage_GetCropBox: sym!(FPDFPage_GetCropBox),
            FPDFPage_SetCropBox: sym!(FPDFPage_SetCropBox),
            FPDFPage_CreateAnnot: sym!(FPDFPage_CreateAnnot),
            FPDFPage_GetAnnotCount: sym!(FPDFPage_GetAnnotCount),
            FPDFPage_GetAnnot: sym!(FPDFPage_GetAnnot),
            FPDFPage_CloseAnnot: sym!(FPDFPage_CloseAnnot),
            FPDFPage_RemoveAnnot: sym!(FPDFPage_RemoveAnnot),
            FPDFAnnot_GetStringValue: sym!(FPDFAnnot_GetStringValue),
            FPDFAnnot_GetLink: sym!(FPDFAnnot_GetLink),
            FPDFAnnot_GetSubtype: sym!(FPDFAnnot_GetSubtype),
            FPDFAnnot_SetColor: sym!(FPDFAnnot_SetColor),
            FPDFAnnot_SetRect: sym!(FPDFAnnot_SetRect),
            FPDFAnnot_GetColor: sym!(FPDFAnnot_GetColor),
            FPDFAnnot_GetAP: sym!(FPDFAnnot_GetAP),
            FPDFAnnot_SetAP: sym!(FPDFAnnot_SetAP),
            FPDFAnnot_CountAttachmentPoints: sym!(FPDFAnnot_CountAttachmentPoints),
            FPDFAnnot_GetAttachmentPoints: sym!(FPDFAnnot_GetAttachmentPoints),
            FPDFAnnot_GetRect: sym!(FPDFAnnot_GetRect),
            FPDFAnnot_AppendAttachmentPoints: sym!(FPDFAnnot_AppendAttachmentPoints),
            FPDFAnnot_AppendObject: sym!(FPDFAnnot_AppendObject),
            FPDFAnnot_AddInkStroke: sym!(FPDFAnnot_AddInkStroke),
            FPDFAnnot_SetBorder: sym!(FPDFAnnot_SetBorder),
            FPDFAnnot_SetStringValue: sym!(FPDFAnnot_SetStringValue),
            FPDFAnnot_SetFlags: sym!(FPDFAnnot_SetFlags),
            FPDFPageObj_NewTextObj: sym!(FPDFPageObj_NewTextObj),
            FPDFText_SetText: sym!(FPDFText_SetText),
            FPDFTextObj_SetTextRenderMode: sym!(FPDFTextObj_SetTextRenderMode),
            FPDFPageObj_CreateNewRect: sym!(FPDFPageObj_CreateNewRect),
            FPDFPageObj_SetFillColor: sym!(FPDFPageObj_SetFillColor),
            FPDFPageObj_SetStrokeColor: sym!(FPDFPageObj_SetStrokeColor),
            FPDFPageObj_SetStrokeWidth: sym!(FPDFPageObj_SetStrokeWidth),
            FPDFPageObj_SetBlendMode: sym!(FPDFPageObj_SetBlendMode),
            FPDFPageObj_SetLineCap: sym!(FPDFPageObj_SetLineCap),
            FPDFPageObj_SetLineJoin: sym!(FPDFPageObj_SetLineJoin),
            FPDFPageObj_SetDashArray: sym!(FPDFPageObj_SetDashArray),
            FPDFPageObj_TransformF: sym!(FPDFPageObj_TransformF),
            FPDFPageObj_Destroy: sym!(FPDFPageObj_Destroy),
            FPDFPath_SetDrawMode: sym!(FPDFPath_SetDrawMode),
            FPDFPage_InsertObject: sym!(FPDFPage_InsertObject),
            FPDFPage_GenerateContent: sym!(FPDFPage_GenerateContent),
            FPDFDOC_InitFormFillEnvironment: sym!(FPDFDOC_InitFormFillEnvironment),
            FPDFDOC_ExitFormFillEnvironment: sym!(FPDFDOC_ExitFormFillEnvironment),
            FORM_OnAfterLoadPage: sym!(FORM_OnAfterLoadPage),
            FORM_OnBeforeClosePage: sym!(FORM_OnBeforeClosePage),
            FORM_OnLButtonDown: sym!(FORM_OnLButtonDown),
            FORM_OnLButtonUp: sym!(FORM_OnLButtonUp),
            FORM_SelectAllText: sym!(FORM_SelectAllText),
            FORM_ReplaceSelection: sym!(FORM_ReplaceSelection),
            FORM_SetIndexSelected: sym!(FORM_SetIndexSelected),
            FORM_ForceToKillFocus: sym!(FORM_ForceToKillFocus),
            FPDFAnnot_GetFormFieldType: sym!(FPDFAnnot_GetFormFieldType),
            FPDFAnnot_GetFormFieldName: sym!(FPDFAnnot_GetFormFieldName),
            FPDFAnnot_GetFormFieldValue: sym!(FPDFAnnot_GetFormFieldValue),
            FPDFAnnot_GetFormFieldFlags: sym!(FPDFAnnot_GetFormFieldFlags),
            FPDFAnnot_IsChecked: sym!(FPDFAnnot_IsChecked),
            FPDFAnnot_GetOptionCount: sym!(FPDFAnnot_GetOptionCount),
            FPDFAnnot_GetOptionLabel: sym!(FPDFAnnot_GetOptionLabel),
            FPDFAnnot_IsOptionSelected: sym!(FPDFAnnot_IsOptionSelected),
            FPDFAnnot_GetFontSize: sym!(FPDFAnnot_GetFontSize),
            FPDFPage_CountObjects: sym!(FPDFPage_CountObjects),
            FPDFPage_GetObject: sym!(FPDFPage_GetObject),
            FPDFPage_RemoveObject: sym!(FPDFPage_RemoveObject),
            FPDFPageObj_GetType: sym!(FPDFPageObj_GetType),
            FPDFTextObj_GetFont: sym!(FPDFTextObj_GetFont),
            FPDFFont_GetBaseFontName: sym!(FPDFFont_GetBaseFontName),
            FPDFText_LoadStandardFont: sym!(FPDFText_LoadStandardFont),
            FPDFFont_GetGlyphWidth: sym!(FPDFFont_GetGlyphWidth),
            FPDFFont_Close: sym!(FPDFFont_Close),
            FPDFFont_GetWeight: sym!(FPDFFont_GetWeight),
            FPDFPageObj_GetBounds: sym!(FPDFPageObj_GetBounds),
            FPDFPageObj_NewImageObj: sym!(FPDFPageObj_NewImageObj),
            FPDFImageObj_SetBitmap: sym!(FPDFImageObj_SetBitmap),
            FPDFImageObj_SetMatrix: sym!(FPDFImageObj_SetMatrix),
            FPDFImageObj_GetImagePixelSize: sym!(FPDFImageObj_GetImagePixelSize),
            FPDFPageObj_GetMatrix: sym!(FPDFPageObj_GetMatrix),
            FPDFPageObj_GetFillColor: sym!(FPDFPageObj_GetFillColor),
            FPDFFormObj_CountObjects: sym!(FPDFFormObj_CountObjects),
            FPDFFormObj_GetObject: sym!(FPDFFormObj_GetObject),
            FPDFPageObj_CreateNewPath: sym!(FPDFPageObj_CreateNewPath),
            FPDFPath_MoveTo: sym!(FPDFPath_MoveTo),
            FPDFPath_LineTo: sym!(FPDFPath_LineTo),
            FPDFPath_BezierTo: sym!(FPDFPath_BezierTo),
            FPDFPath_Close: sym!(FPDFPath_Close),
            FPDFPath_GetDrawMode: sym!(FPDFPath_GetDrawMode),
            FPDFPath_CountSegments: sym!(FPDFPath_CountSegments),
            FPDFPath_GetPathSegment: sym!(FPDFPath_GetPathSegment),
            FPDFPageObj_GetClipPath: sym!(FPDFPageObj_GetClipPath),
            FPDFClipPath_CountPaths: sym!(FPDFClipPath_CountPaths),
            FPDFClipPath_CountPathSegments: sym!(FPDFClipPath_CountPathSegments),
            FPDFClipPath_GetPathSegment: sym!(FPDFClipPath_GetPathSegment),
            FPDFPathSegment_GetPoint: sym!(FPDFPathSegment_GetPoint),
            FPDFPathSegment_GetType: sym!(FPDFPathSegment_GetType),
            FPDFPathSegment_GetClose: sym!(FPDFPathSegment_GetClose),
        };

        let config = FPDF_LIBRARY_CONFIG {
            version: 2,
            m_pUserFontPaths: std::ptr::null(),
            m_pIsolate: std::ptr::null_mut(),
            m_v8EmbedderSlot: 0,
        };
        // SAFETY: Called once before any other PDFium call with valid version=2 config.
        unsafe { (fns.FPDF_InitLibraryWithConfig)(&config) };

        let arc = Arc::new(Self {
            _library: library,
            fns,
            api_lock: ApiLock::new(),
        });
        let _ = GLOBAL_LIB.set(Arc::clone(&arc));
        Ok(GLOBAL_LIB.get().cloned().unwrap_or(arc))
    }
}

pub fn decode_utf16le_nul(buf: &[u8]) -> String {
    let units: Vec<c_ushort> = buf
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&[lo, hi]| u16::from_le_bytes([lo, hi]))
        .take_while(|&u| u != 0)
        .collect();
    String::from_utf16_lossy(&units)
}

pub fn encode_utf16le_nul(s: &str) -> Vec<u16> {
    let mut out: Vec<u16> = s.encode_utf16().collect();
    out.push(0);
    out
}

fn candidate_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Ok(env_path) = std::env::var("OXIE_PDFIUM_PATH") {
        paths.push(PathBuf::from(env_path));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(exe_dir) = exe.parent()
    {
        // Inside Oxie.app/Contents/MacOS/oxie -> ../Frameworks/libpdfium.dylib
        paths.push(exe_dir.join("../Frameworks/libpdfium.dylib"));
        paths.push(exe_dir.join("libpdfium.dylib"));
    }
    // Workspace fallback for `cargo run` / `cargo test`.
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    paths.push(manifest_dir.join("../../vendor/pdfium/lib/libpdfium.dylib"));
    paths
}
