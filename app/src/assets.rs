//! 应用图标资源：gpui-kit 默认组件图标 + 应用侧栏需要的 Lucide 图标。
//!
//! 说明：`gpui_kit::assets::Assets` 只打包组件自身用到的默认图标集（不含 House / Rocket 等），
//! 直接用它渲染侧栏会报 `could not find asset at path "icons/house.svg"`；
//! `AllAssets` 会打包整套 Lucide（体积大）。这里用 `icon_assets!` 只嵌入实际用到的
//! 额外图标，再与默认 `Assets` 组合。

use std::borrow::Cow;

use gpui_kit::{AssetSource, Result, SharedString};

// 应用额外用到的 Lucide 图标（侧栏导航）
gpui_kit::assets::icon_assets!(
    AppIcons,
    [House, Rocket, Network, Settings, FileText, Info]
);

/// GPUI 应用资源源：先查组件默认图标，再查应用额外图标
pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match gpui_kit::assets::Assets.load(path) {
            Ok(Some(data)) => Ok(Some(data)),
            _ => AppIcons.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut list = gpui_kit::assets::Assets.list(path).unwrap_or_default();
        list.extend(AppIcons.list(path).unwrap_or_default());
        Ok(list)
    }
}
