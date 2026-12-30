/// 本文本服务的 CLSID。
pub const TIP_CLSID: windows_core::GUID =
    windows_core::GUID::from_u128(0xD6C8EBB5_3BBF_4291_A50F_B4C352C2B09C);
/// CLSID 的注册表字符串形式（与 [`TIP_CLSID`] 保持同步）。
pub const TIP_CLSID_STR: &str = "{D6C8EBB5-3BBF-4291-A50F-B4C352C2B09C}";
/// 语言 Profile GUID（zh-CN / 0x0804）。
pub const PROFILE_GUID: windows_core::GUID =
    windows_core::GUID::from_u128(0x0FEC615F_6CEB_488F_9790_155377197142);
/// 中文（简体）LANGID。
pub const LANGID_ZH_CN: u16 = 0x0804;
