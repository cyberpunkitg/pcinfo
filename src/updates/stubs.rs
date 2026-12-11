//! Placeholders for board makers whose BIOS lists are not read yet (MSI, Gigabyte): they
//! say so instead of staying silent, so the Updates tab shows why there is no BIOS line.

use super::{SystemInfo, UpdateItem, UpdateProvider};

pub struct MsiBios;
pub struct GigabyteBios;

/// Whether the board maker names any of `names` (case-insensitive).
fn maker_is(sys: &SystemInfo, names: &[&str]) -> bool {
    sys.board_maker.as_deref().is_some_and(|maker| {
        let maker = maker.to_lowercase();
        names.iter().any(|n| maker.contains(&n.to_lowercase()))
    })
}

impl UpdateProvider for MsiBios {
    fn name(&self) -> &'static str {
        "MSI BIOS"
    }

    fn applies(&self, sys: &SystemInfo) -> bool {
        maker_is(sys, &["micro-star", "msi"])
    }

    fn check(&self, _sys: &SystemInfo) -> Result<Vec<UpdateItem>, String> {
        Err("checking MSI boards is not supported yet: look on the maker's support page".to_string())
    }
}

impl UpdateProvider for GigabyteBios {
    fn name(&self) -> &'static str {
        "Gigabyte BIOS"
    }

    fn applies(&self, sys: &SystemInfo) -> bool {
        maker_is(sys, &["gigabyte"])
    }

    fn check(&self, _sys: &SystemInfo) -> Result<Vec<UpdateItem>, String> {
        Err("checking Gigabyte boards is not supported yet: look on the maker's support page".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sys(maker: Option<&str>) -> SystemInfo {
        SystemInfo { board_maker: maker.map(str::to_string), ..Default::default() }
    }

    #[test]
    fn msi_maker_only_matches_msi() {
        let s = sys(Some("Micro-Star International Co., Ltd."));
        assert!(MsiBios.applies(&s));
        assert!(!GigabyteBios.applies(&s));
    }

    #[test]
    fn gigabyte_maker_only_matches_gigabyte() {
        let s = sys(Some("Gigabyte Technology Co., Ltd."));
        assert!(GigabyteBios.applies(&s));
        assert!(!MsiBios.applies(&s));
    }

    #[test]
    fn unknown_maker_matches_neither() {
        let s = SystemInfo::default();
        assert!(!MsiBios.applies(&s));
        assert!(!GigabyteBios.applies(&s));
    }

    #[test]
    fn check_says_why() {
        let s = sys(Some("Micro-Star International Co., Ltd."));
        assert_eq!(MsiBios.check(&s), Err("checking MSI boards is not supported yet: look on the maker's support page".to_string()));
        let s = sys(Some("Gigabyte Technology Co., Ltd."));
        assert_eq!(GigabyteBios.check(&s), Err("checking Gigabyte boards is not supported yet: look on the maker's support page".to_string()));
    }
}
