//! What Excel shows in a cell for a number and its format code: gridcraft-numfmt (shared with
//! the formulas' `TEXT()`, and with RAS), which writes Japanese Excel's formats too (`G/標準`,
//! eras, `aaa`, `[DBNum1]`). What is xljs's own: the system's date and time formats
//! (`[$-F800]`, `[$-F400]`) in the language of the messages, and `file_code`.
use gridcraft_core::{DateSystem, Value};
use gridcraft_numfmt::{NumberFormat, format_value};

fn shown(f: f64, code: &str, date1904: bool) -> String {
    let sys = if date1904 { DateSystem::D1904 } else { DateSystem::D1900 };
    format_value(&Value::Number(f), &NumberFormat::parse_cached(&system_format(code)), sys).text
}

/// `[$-F800]` / `[$-F400]`: the system's long date / time format, whatever follows; as Windows
/// writes it in the language of the messages.
fn system_format(code: &str) -> std::borrow::Cow<'_, str> {
    let upper = code.trim_start().to_uppercase();
    let ja = crate::i18n::lang() == "ja";
    if upper.starts_with("[$-F800]") {
        return if ja { "yyyy\"年\"m\"月\"d\"日\"" } else { "dddd, mmmm d, yyyy" }.into();
    }
    if upper.starts_with("[$-F400]") {
        return if ja { "h:mm:ss" } else { "h:mm:ss AM/PM" }.into();
    }
    code.into()
}

/// A number format as files hold it: `G/標準`, which is how Japanese Excel
/// shows the General keyword (`[DBNum1][$-411]G/標準`), is `General` there.
pub fn file_code(code: &str) -> std::borrow::Cow<'_, str> {
    if !code.contains("/標準") {
        return code.into();
    }
    let mut out = String::with_capacity(code.len());
    let mut rest = code;
    let (mut quoted, mut skip) = (false, false);
    while let Some(c) = rest.chars().next() {
        let word = "g/標準";
        if !quoted && !skip && rest.get(..word.len()).is_some_and(|w| w.eq_ignore_ascii_case(word)) {
            out.push_str("General");
            rest = &rest[word.len()..];
            continue;
        }
        match c {
            _ if skip => skip = false,
            '"' => quoted = !quoted,
            '\\' | '_' | '*' if !quoted => skip = true,
            _ => {}
        }
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out.into()
}

/// General, as Excel shows it in a column wide enough: at most 11 characters
/// besides the sign (`1.23457E+11`, `0.333333333`).
pub fn general(f: f64) -> String {
    shown(f, "General", false)
}

/// Formats a number with a format code.
pub fn format_number(f: f64, code: &str) -> String {
    shown(f, code, false)
}

/// What Excel shows in a cell holding the number `f` with this format code.
/// `########` for what a date cannot show (a negative number, one past
/// 9999-12-31), as Excel fills the cell with it.
pub fn format_serial(f: f64, code: &str, _date: bool, date1904: bool) -> String {
    shown(f, code, date1904)
}

/// Formats a wall-clock time (y, month, d, h, mi, s, ms) with a date code.
pub fn format_date(t: (i32, u32, u32, u32, u32, u32, u32), code: &str) -> String {
    let (y, mo, d, h, mi, s, ms) = t;
    shown(super::xlsx::to_serial(y, mo, d, h, mi, s, ms, false), code, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers() {
        assert_eq!(format_number(1200.0, "#,##0"), "1,200");
        assert_eq!(format_number(1234567.891, "#,##0.00"), "1,234,567.89");
        assert_eq!(format_number(0.256, "0.0%"), "25.6%");
        assert_eq!(format_number(3.0, "0.0"), "3.0");
        assert_eq!(format_number(-5.0, "#,##0;[Red]-#,##0"), "-5");
        assert_eq!(format_number(800.5, "General"), "800.5");
        assert_eq!(format_number(12.0, "0\"円\""), "12円");
        assert_eq!(general(0.1 + 0.2), "0.3");
    }

    /// What Excel 2021 shows (tools/excel-verify).
    #[test]
    fn rounding_as_excel() {
        // Half away from zero, on the 15 digits Excel keeps.
        assert_eq!(format_number(1234.5, "#,##0"), "1,235");
        assert_eq!(format_number(-1234.5, "#,##0"), "-1,235");
        assert_eq!(format_number(0.5, "0"), "1");
        assert_eq!(format_number(1.005, "0.00"), "1.01");
        assert_eq!(format_number(2.5, "0"), "3");
        assert_eq!(format_number(-1234.5678, "#,##0.00"), "-1,234.57");
        assert_eq!(format_number(99.995, "0.00"), "100.00");
    }

    #[test]
    fn general_as_excel() {
        for (f, want) in [
            (1.0 / 3.0, "0.333333333"),
            (-1.0 / 3.0, "-0.333333333"),
            (1.0 / 7.0 * 1000.0, "142.8571429"),
            (1.0 / 7.0 / 1000.0, "0.000142857"),
            (1.0 / 7.0 / 100000.0, "1.42857E-06"),
            (std::f64::consts::PI * 1e10, "31415926536"),
            (std::f64::consts::PI * 1e11, "3.14159E+11"),
            (12345678901.0, "12345678901"),
            (123456789012.0, "1.23457E+11"),
            (100000000000.0, "1E+11"),
            (1e15, "1E+15"),
            (1e20, "1E+20"),
            (1e100, "1E+100"),
            (1.5e-5, "0.000015"),
            (0.0001234567891, "0.000123457"),
            (1e-10, "1E-10"),
            (1e-4 / 3.0, "3.33333E-05"),
            (999999999.99, "1000000000"),
            (12345.678901234, "12345.6789"),
            (0.1 + 0.2, "0.3"),
            (-0.000001, "-0.000001"),
            (123.456, "123.456"),
        ] {
            assert_eq!(general(f), want, "{f}");
        }
    }

    #[test]
    fn scientific_and_fractions() {
        assert_eq!(format_number(-1234.5678, "0.00E+00"), "-1.23E+03");
        assert_eq!(format_number(1234.5678, "0.00E+00"), "1.23E+03");
        assert_eq!(format_number(0.00012, "0.0E+00"), "1.2E-04");
        assert_eq!(format_number(46113.5625, "##0.0E+0"), "46.1E+3");
        assert_eq!(format_number(0.5, "##0.0E+0"), "500.0E-3");
        assert_eq!(format_number(1234.5, "##0.0E+0"), "1.2E+3");
        assert_eq!(format_number(-1234.5678, "##0.0E+0"), "-1.2E+3");
        assert_eq!(format_number(0.75, "# ?/?"), " 3/4");
        assert_eq!(format_number(46113.5625, "# ?/?"), "46113 4/7");
        assert_eq!(format_number(46113.5625, "# ??/??"), "46113  9/16");
        assert_eq!(format_number(-1234.5678, "# ??/??"), "-1234 46/81");
        assert_eq!(format_number(-1234.5678, "# ?/?"), "-1234 4/7");
        assert_eq!(format_number(1.25, "# ??/??"), "1  1/4 ");
        assert_eq!(format_number(0.5, "# ??/??"), "  1/2 ");
        assert_eq!(format_number(0.5, "?/?"), "1/2");
        assert_eq!(format_number(1.5, "?/?"), "3/2");
        assert_eq!(format_number(2.3, "# ?/4"), "2 1/4");
        assert_eq!(format_number(3.0, "# ?/?"), "3    ");
    }

    #[test]
    fn serials_as_excel() {
        let s = |f: f64, code: &str, date: bool| format_serial(f, code, date, false);
        // Elapsed time.
        assert_eq!(s(1.5, "[h]:mm", false), "36:00");
        assert_eq!(s(46113.5625, "[h]:mm:ss", true), "1106725:30:00");
        assert_eq!(s(1234.5, "[h]:mm:ss", true), "29628:00:00");
        assert_eq!(s(0.5, "[h]:mm:ss", true), "12:00:00");
        assert_eq!(s(0.0625, "[mm]:ss", false), "90:00");
        assert_eq!(s(1.0 / 86400.0 * 75.5, "[s].0", false), "75.5");
        // Dates and times.
        assert_eq!(s(46113.0, "aaaa", true), "水曜日");
        assert_eq!(s(46113.5625, "yyyy/m/d h:mm", true), "2026/4/1 13:30");
        assert_eq!(s(0.5, "yyyy/m/d", true), "1900/1/0");
        assert_eq!(s(0.5, "h:mm", true), "12:00");
        assert_eq!(s(-1234.5678, "yyyy/m/d", true), "########");
        // Numbers.
        assert_eq!(s(-1234.5678, "#,##0", false), "-1,235");
        assert!(crate::api::xlsx::date_format_code("aaaa"));
        assert!(crate::api::xlsx::date_format_code("aaa"));
        assert!(!crate::api::xlsx::date_format_code("\"aaa\"0"));
    }

    #[test]
    fn built_in_formats_of_japanese_excel() {
        use crate::api::xlsx::builtin_code;
        let s = |f: f64, id: u32| format_serial(f, builtin_code(id).unwrap(), crate::api::xlsx::builtin_date_fmt(id), false);
        assert_eq!(s(-1234.5678, 5), "¥-1,235");
        assert_eq!(s(1234.5, 8), "¥1,234.50");
        assert_eq!(s(-1234.5678, 23), "($1,235)");
        assert_eq!(s(1234.5, 24), "$1,235 ");
        assert_eq!(s(-1234.5678, 38), "-1,235");
        assert_eq!(s(46113.5625, 40), "46,113.56");
        assert_eq!(s(0.5, 59), "1");
        assert_eq!(s(46113.5625, 72), "2026/4/1");
        assert_eq!(s(46113.5625, 80), "1106725:30:00");
        assert_eq!(s(46113.5625, 81), "30:00.0");
        assert_eq!(s(-1234.5678, 41).trim(), "-1,235");
    }

    #[test]
    fn dates() {
        let t = (2026, 4, 1, 13, 5, 9, 0);
        assert_eq!(format_date(t, "yyyy/m/d"), "2026/4/1");
        assert_eq!(format_date(t, "yyyy/m/d h:mm"), "2026/4/1 13:05");
        assert_eq!(format_date(t, "yyyy\"年\"m\"月\"d\"日\"(aaa)"), "2026年4月1日(水)");
        assert_eq!(format_date(t, "h:mm:ss AM/PM"), "1:05:09 PM");
        assert_eq!(format_date(t, "mm-dd-yy"), "04-01-26");
    }

    #[test]
    fn japanese_eras() {
        let t = (2026, 4, 1, 0, 0, 0, 0);
        assert_eq!(format_date(t, "[$-411]ggge\"年\"m\"月\"d\"日\""), "令和8年4月1日");
        assert_eq!(format_date(t, "[$-411]ge.m.d"), "R8.4.1");
        assert_eq!(format_date(t, "gg ee"), "令 08");
        assert_eq!(format_date((2019, 4, 30, 0, 0, 0, 0), "ggge年"), "平成31年");
        assert_eq!(format_date((2019, 5, 1, 0, 0, 0, 0), "ggge年"), "令和1年");
        assert_eq!(format_date((2019, 5, 1, 0, 0, 0, 0), "[$-ja-JP-x-gannen]ggge\"年\""), "令和元年");
        assert_eq!(format_date((1989, 1, 7, 0, 0, 0, 0), "ggge"), "昭和64");
        assert_eq!(format_date((1926, 12, 25, 0, 0, 0, 0), "ggge"), "昭和1");
        assert!(crate::api::xlsx::date_format_code("[$-411]ggge\"年\"m\"月\"d\"日\""));
        assert!(crate::api::xlsx::date_format_code("ggge"));
        assert!(!crate::api::xlsx::date_format_code("0.00E+00"));
    }

    #[test]
    fn general_with_text() {
        assert_eq!(format_number(3.0, "General\"個\""), "3個");
        assert_eq!(format_number(-1234.5, "\"約\"General"), "-約1234.5");
        assert_eq!(format_number(1234.5, "G/標準"), "1234.5");
        assert_eq!(format_number(12.0, "[$-411]General"), "12");
    }

    #[test]
    fn kanji_numbers() {
        // 漢数字・大字: the whole part with units.
        assert_eq!(format_number(1234.0, "[DBNum1][$-411]General"), "千二百三十四");
        assert_eq!(format_number(12345.0, "[DBNum1]G/標準"), "一万二千三百四十五");
        assert_eq!(format_number(123456.0, "[DBNum1]"), "十二万三千四百五十六");
        assert_eq!(format_number(123456.0, "[DBNum2][$-411]General"), "壱拾弐萬参阡四百伍拾六");
        assert_eq!(format_number(987654321.0, "[DBNum2]General"), "九億八阡七百六拾伍萬四阡参百弐拾壱");
        assert_eq!(format_number(987654321.0, "[DBNum3]General"), "９億８千７百６十５万４千３百２十１");
        assert_eq!(format_number(0.0, "[DBNum1]General"), "〇");
        assert_eq!(format_number(-1234.0, "[DBNum1]General"), "-千二百三十四");
        assert_eq!(format_number(1234.5, "[DBNum1]General"), "千二百三十四.五");
        assert_eq!(format_number(123456789012.0, "[DBNum1]General"), "千二百三十四億五千六百七十八万九千十二");
        assert_eq!(format_number(10800.0, "\"金\"[DBNum2][$-411]General\"円也\""), "金壱萬八百円也");
        assert_eq!(format_number(1500.0, "[DBNum1]General\"円\""), "千五百円");
        // 全角 and the digit placeholders: digit by digit.
        assert_eq!(format_number(123456789.0, "[DBNum1]0"), "一二三四五六七八九");
        assert_eq!(format_number(12345.0, "[DBNum1]#,##0"), "一二,三四五");
        assert_eq!(format_number(10.5, "[DBNum1]0.00"), "一〇.五〇");
        assert_eq!(format_number(12345.0, "[DBNum2]0"), "壱弐参四伍");
        assert_eq!(format_number(1234.0, "[DBNum3][$-411]0"), "１２３４");
        assert_eq!(format_number(1200.0, "[DBNum3][$-411]#,##0\"円\""), "１,２００円");
        assert_eq!(format_number(-12.0, "[DBNum1]0"), "-一二");
        // The digits of literal text are its own; each section has its tag.
        assert_eq!(format_number(12.0, "[DBNum1]\"第1期 \"0"), "第1期 一二");
        assert_eq!(format_number(-12.0, "[DBNum1]0;[DBNum3]0"), "１２");
        assert_eq!(format_number(-12.0, "0;[DBNum1]General"), "十二");
        assert_eq!(format_number(12.0, "[DBNum4]0"), "12");
        assert_eq!(format_number(12.0, "\"[DBNum1]\"0"), "[DBNum1]12");
    }

    #[test]
    fn kanji_dates() {
        let t = (2026, 10, 7, 12, 5, 9, 250);
        assert_eq!(format_date(t, "[DBNum1][$-411]yyyy\"年\"m\"月\"d\"日\""), "二〇二六年十月七日");
        assert_eq!(format_date(t, "[DBNum1][$-411]ggge\"年\"m\"月\"d\"日\""), "令和八年十月七日");
        assert_eq!(format_date((2019, 4, 30, 0, 0, 0, 0), "[DBNum1]ggge\"年\"m\"月\"d\"日\""), "平成三十一年四月三十日");
        assert_eq!(format_date((2026, 12, 22, 0, 0, 0, 0), "[DBNum1]m\"月\"d\"日\"(aaa)"), "十二月二十二日(火)");
        assert_eq!(format_date((2019, 5, 1, 0, 0, 0, 0), "[DBNum1][$-ja-JP-x-gannen]ggge\"年\""), "令和元年");
        assert_eq!(format_date(t, "[DBNum1]yyyy/mm/dd"), "二〇二六/十/〇七");
        assert_eq!(format_date(t, "[DBNum1]h\"時\"mm\"分\""), "十二時〇五分");
        assert_eq!(format_date(t, "[DBNum1]s.00"), "九.二五");
        assert_eq!(format_date(t, "[DBNum1]d-mmm"), "七-Oct");
        assert_eq!(format_date((2019, 4, 30, 0, 0, 0, 0), "[DBNum2]ggge\"年\"m\"月\"d\"日\""), "平成参拾壱年四月参拾日");
        assert_eq!(format_date((2026, 12, 22, 0, 0, 0, 0), "[DBNum3][$-411]yyyy\"年\"m\"月\"d\"日\""), "２０２６年１２月２２日");
        assert_eq!(format_date(t, "[DBNum3]ggge\"年\"mm\"月\"dd\"日\""), "令和８年１０月０７日");
        assert!(crate::api::xlsx::date_format_code("[DBNum1][$-411]ggge\"年\"m\"月\"d\"日\""));
        assert!(!crate::api::xlsx::date_format_code("[DBNum1][$-411]General"));
        assert!(!crate::api::xlsx::date_format_code("[DBNum3][$-411]#,##0"));
    }

    #[test]
    fn system_formats() {
        let t = (2026, 7, 30, 13, 5, 9, 0);
        let code = "[$-F800]dddd\\,\\ mmmm\\ dd\\,\\ yyyy";
        {
            let _g = crate::testutil::lock_lang("ja");
            assert_eq!(format_date(t, code), "2026年7月30日");
            assert_eq!(format_date(t, "[$-F400]h:mm:ss\\ AM/PM"), "13:05:09");
        }
        let _g = crate::testutil::lock_lang("en");
        assert_eq!(format_date(t, code), "Thursday, July 30, 2026");
    }

    #[test]
    fn general_as_files_hold_it() {
        assert_eq!(file_code("[DBNum1][$-411]G/標準"), "[DBNum1][$-411]General");
        assert_eq!(file_code("g/標準\"個\""), "General\"個\"");
        assert_eq!(file_code("G/標準;-G/標準"), "General;-General");
        // Not the keyword: quoted, escaped, or another text.
        assert_eq!(file_code("0\"G/標準\""), "0\"G/標準\"");
        assert_eq!(file_code("#,##0"), "#,##0");
        assert_eq!(file_code("0\"/標準\""), "0\"/標準\"");
        // "G/標準" is no date format (the g is not the era).
        assert!(!crate::api::xlsx::date_format_code("[DBNum1]G/標準"));
        assert!(!crate::api::xlsx::date_format_code("G/標準\"個\""));
    }
}
