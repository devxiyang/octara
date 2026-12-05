// Horizontal RTL scripts and primary-language defaults from CLDR 48 script metadata
// and language-only likelySubtags. No script inference from regions or extensions.
const RTL_SCRIPTS: &[&str] = &[
    "Adlm", "Arab", "Armi", "Avst", "Chrs", "Cprt", "Elym", "Gara", "Hatr", "Hebr", "Hung", "Khar", "Lydi", "Mand", "Mani", "Mend", "Merc",
    "Mero", "Narb", "Nbat", "Nkoo", "Orkh", "Ougr", "Palm", "Phli", "Phlp", "Phnx", "Prti", "Rohg", "Samr", "Sarb", "Sidt", "Sogd", "Sogo",
    "Syrc", "Thaa", "Yezi",
];
const RTL_LANGUAGES: &[&str] = &[
    "aao", "abh", "abv", "acm", "acq", "acw", "acx", "adf", "ae", "aeb", "aec", "aee", "aeq", "afb", "aib", "aii", "aij", "aiq", "amw",
    "apc", "apd", "ar", "arc", "arq", "ars", "ary", "arz", "ask", "atn", "auj", "auz", "avd", "avl", "ayh", "ayl", "ayn", "ayp", "azb",
    "bal", "bdz", "bej", "bft", "bgn", "bgp", "bhe", "bhm", "bhn", "bjf", "bjm", "bqi", "brh", "brk", "bsh", "bsk", "chg", "cja", "ckb",
    "clh", "czk", "dcc", "def", "deh", "dgl", "dmk", "dml", "dv", "ecy", "esh", "fa", "fay", "faz", "fia", "fub", "gbz", "ggg", "gha",
    "ghr", "gig", "gjk", "gju", "glh", "glk", "grr", "gwc", "gwf", "gwt", "gzi", "hac", "haz", "hbo", "he", "hkh", "hnd", "hno", "hoh",
    "hrt", "hrz", "hss", "huy", "isk", "itk", "iw", "jad", "jat", "jbe", "jbn", "jdg", "ji", "jnd", "jog", "jpa", "jpr", "jrb", "jye",
    "kbu", "kby", "kcy", "kfm", "khw", "klj", "kmz", "kqd", "ks", "ktl", "kvx", "kxp", "lad", "lah", "lhs", "lki", "lrc", "lrk", "lrl",
    "lsa", "lsd", "lss", "luv", "luz", "mby", "mde", "mey", "mfa", "mfi", "mhj", "mid", "mki", "mnj", "mve", "mvy", "myz", "mzb", "mzn",
    "nli", "nlm", "nqo", "ntz", "nyq", "oar", "obm", "odk", "oru", "ota", "otk", "oui", "pal", "pbt", "pgd", "phl", "phn", "phr", "phv",
    "plk", "prc", "prd", "prx", "ps", "psh", "psi", "pst", "qxq", "rdb", "rhg", "rmt", "sam", "sbn", "scl", "sd", "sdb", "sdf", "sdg",
    "sdh", "sds", "sgr", "sgy", "shd", "shm", "shu", "shv", "siy", "siz", "skr", "smp", "smy", "sog", "sqo", "sqt", "srh", "srz", "ssh",
    "sts", "swb", "syc", "syn", "syr", "tjo", "tks", "tmr", "tov", "tra", "trg", "trm", "trw", "ug", "ur", "ush", "uzs", "vaf", "vgr",
    "vmh", "wbk", "wlo", "wne", "wni", "wsv", "xco", "xhe", "xka", "xkc", "xkj", "xkp", "xld", "xly", "xmn", "xmr", "xna", "xpr", "xsa",
    "xsd", "xvi", "ydg", "yhd", "yi", "yih", "yud", "zba", "zdj", "zrp", "zum",
];

pub(super) fn is_rtl_locale(tag: &str) -> bool {
    let is_alpha = |subtag: &str| subtag.bytes().all(|byte| byte.is_ascii_alphabetic());
    let mut subtags = tag.split(['-', '_']);
    let Some(language) = subtags.next().filter(|part| (2..=8).contains(&part.len()) && is_alpha(part)) else { return false };
    let mut next = subtags.next();
    if language.len() <= 3 {
        for _ in 0..3 {
            if !next.is_some_and(|part| part.len() == 3 && is_alpha(part)) {
                break;
            }
            next = subtags.next();
        }
    }
    if let Some(script) = next.filter(|part| part.len() == 4 && is_alpha(part)) {
        return RTL_SCRIPTS.iter().any(|known| known.eq_ignore_ascii_case(script));
    }
    RTL_LANGUAGES.iter().any(|known| known.eq_ignore_ascii_case(language))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_locale_scripts_take_precedence_over_default_languages() {
        for tag in ["ar-EG", "he-IL", "fa-IR", "ur-PK", "ug-CN", "ckb-IQ", "ku-Arab", "pa-Arab", "az-Arab", "SD_aRaB_PK", "zh-yue-Hebr-HK"]
        {
            assert!(is_rtl_locale(tag), "{tag}");
        }
        for tag in [
            "",
            "x-Arab",
            "en-US",
            "zh-Hans",
            "ku-Latn",
            "pa-Guru",
            "az-Latn",
            "ar-Latn",
            "sr-Cyrl",
            "tzm-Tfng",
            "en-x-Arab",
            "en-US-u-nu-arab",
            "en-US-Arab",
        ] {
            assert!(!is_rtl_locale(tag), "{tag}");
        }
        for script in RTL_SCRIPTS {
            assert!(is_rtl_locale(&format!("und-{script}")), "{script}");
        }
        for language in RTL_LANGUAGES {
            assert!(is_rtl_locale(language), "{language}");
        }
    }
}
