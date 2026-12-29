//! What a conversion's two sides are called: `34 eur to usd` is from `Euro`
//! to `US Dollar`, `5 ft to cm` from `Feet` to `Centimeters`.

use std::ops::Range;

/// `CODE name` lines: the currencies fend knows that still have a rate.
const CURRENCIES: &str = include_str!("currencies.txt");

/// What fend reads as a currency besides its code.
const CURRENCY_WORDS: &[(&str, &str)] = &[
    ("$", "USD"),
    ("US$", "USD"),
    ("dollar", "USD"),
    ("dollars", "USD"),
    ("€", "EUR"),
    ("euro", "EUR"),
    ("euros", "EUR"),
    ("£", "GBP"),
    ("¥", "JPY"),
    ("AU$", "AUD"),
    ("HK$", "HKD"),
    ("NZ$", "NZD"),
    ("zł", "PLN"),
    ("zl", "PLN"),
    ("₺", "TRY"),
    ("TL", "TRY"),
];

/// A name and the ways fend lets one write the unit, all the same size. A
/// unit not here is shown without a name.
const UNITS: &[(&str, &str)] = &[
    ("Nanometers", "nm nanometer nanometers"),
    ("Micrometers", "um µm micron microns micrometer micrometers"),
    ("Millimeters", "mm millimeter millimeters"),
    (
        "Centimeters",
        "cm centimeter centimeters centimetre centimetres",
    ),
    ("Meters", "m meter meters metre metres"),
    (
        "Kilometers",
        "km Km kilometer kilometers kilometre kilometres",
    ),
    ("Inches", "inch inches \""),
    ("Feet", "ft FT foot feet '"),
    ("Yards", "yd yard yards"),
    ("Miles", "mi mile miles"),
    ("Nautical Miles", "nmi NM nautical_mile nautical_miles"),
    ("Light Years", "ly lightyear lightyears light_years"),
    ("Astronomical Units", "au AU"),
    ("Milligrams", "mg milligram milligrams"),
    ("Grams", "g gram grams"),
    ("Kilograms", "kg Kg kilogram kilograms"),
    ("Tonnes", "t tonne tonnes"),
    ("Ounces", "oz OZ ounce ounces"),
    ("Pounds", "lb LB lbs pound pounds"),
    ("Stones", "st stone stones"),
    ("Carats", "ct carat carats"),
    ("Milliliters", "ml mL milliliter milliliters cc"),
    ("Centiliters", "cl cL centiliter centiliters"),
    ("Deciliters", "dl dL deciliter deciliters"),
    ("Liters", "l L liter liters litre litres"),
    ("Teaspoons", "tsp teaspoon teaspoons"),
    ("Tablespoons", "tbsp tablespoon tablespoons"),
    ("Fluid Ounces", "floz fluid_ounce"),
    ("Cups", "cup cups"),
    ("Pints", "pt pint pints"),
    ("Quarts", "qt quart quarts"),
    ("Gallons", "gal gallon gallons"),
    ("Milliseconds", "ms millisecond milliseconds"),
    ("Seconds", "s sec secs second seconds"),
    ("Minutes", "min mins minute minutes"),
    ("Hours", "h hr hrs hour hours"),
    ("Days", "d day days"),
    ("Weeks", "wk week weeks"),
    ("Months", "mo month months"),
    ("Years", "yr year years"),
    ("Meters per Second", "m/s"),
    ("Kilometers per Hour", "km/h kph kmh"),
    ("Miles per Hour", "mph mi/h"),
    ("Feet per Second", "ft/s fps"),
    ("Knots", "kn knot knots"),
    ("Square Centimeters", "cm^2 cm2 sqcm"),
    ("Square Meters", "m^2 m2 sqm"),
    ("Square Kilometers", "km^2 km2 sqkm"),
    ("Square Feet", "ft^2 ft2 sqft"),
    ("Square Miles", "mi^2 mi2 sqmi"),
    ("Hectares", "ha hectare hectares"),
    ("Acres", "acre acres"),
    ("Cubic Meters", "m^3 m3 cbm"),
    ("Cubic Feet", "ft^3 ft3 cbft"),
    ("Bits", "b bit bits"),
    ("Kilobits", "kb kilobit kilobits"),
    ("Megabits", "Mb megabit megabits"),
    ("Gigabits", "Gb gigabit gigabits"),
    ("Bytes", "B byte bytes"),
    ("Kilobytes", "kB KB kilobyte kilobytes"),
    ("Megabytes", "MB megabyte megabytes"),
    ("Gigabytes", "GB gigabyte gigabytes"),
    ("Terabytes", "TB terabyte terabytes"),
    ("Petabytes", "PB petabyte petabytes"),
    ("Kibibytes", "KiB kibibyte kibibytes"),
    ("Mebibytes", "MiB mebibyte mebibytes"),
    ("Gibibytes", "GiB gibibyte gibibytes"),
    ("Tebibytes", "TiB tebibyte tebibytes"),
    ("Megabits per Second", "Mbps"),
    ("Gigabits per Second", "Gbps"),
    ("Joules", "J joule joules"),
    ("Kilojoules", "kJ kilojoule kilojoules"),
    ("Calories", "cal calorie calories"),
    ("Kilocalories", "kcal kilocalorie kilocalories"),
    ("Watt Hours", "Wh"),
    ("Kilowatt Hours", "kWh"),
    ("Watts", "W watt watts"),
    ("Kilowatts", "kW kilowatt kilowatts"),
    ("Horsepower", "hp horsepower"),
    ("Pascals", "Pa pascal pascals"),
    ("Kilopascals", "kPa kilopascal kilopascals"),
    ("Bars", "bar"),
    ("Atmospheres", "atm atmosphere atmospheres"),
    ("Pounds per Square Inch", "psi"),
    ("Millimeters of Mercury", "mmHg"),
    ("Degrees", "deg degree degrees °"),
    ("Radians", "rad radian radians"),
];

const BASES: &[(&str, &str)] = &[
    ("Decimal", "decimal"),
    ("Hexadecimal", "hex hexadecimal"),
    ("Binary", "binary"),
    ("Octal", "octal"),
];

pub(super) struct Names {
    pub from: Option<&'static str>,
    pub to: Option<&'static str>,
    /// The result is an amount of a currency.
    pub money: bool,
}

/// Where the word between the two sides of `5 ft to cm` is: the last `to`,
/// `in` or `as` with something before and after it.
pub fn connector(text: &str) -> Option<Range<usize>> {
    let mut end = 0;
    let words: Vec<Range<usize>> = text
        .split(' ')
        .map(|word| {
            let start = end;
            end = start + word.len() + 1;
            start..start + word.len()
        })
        .filter(|word| !word.is_empty())
        .collect();
    let between = words.get(1..words.len().saturating_sub(1))?;
    let is_connector = |word: &&Range<usize>| {
        ["to", "in", "as"]
            .iter()
            .any(|c| text[(*word).clone()].eq_ignore_ascii_case(c))
    };
    between.iter().rfind(is_connector).cloned()
}

/// The names in a query that converts; `None` for any other.
pub(super) fn names(query: &str) -> Option<Names> {
    let connector = connector(query)?;
    let from = query[..connector.start].trim();
    let to = query[connector.end..].trim();
    if let Some(base) = find(BASES, to) {
        return Some(Names {
            from: base_of(from),
            to: Some(base),
            money: false,
        });
    }
    let unit = find(UNITS, to);
    let currency = if unit.is_none() { currency(to) } else { None };
    Some(Names {
        // Units first: `cup` is a measure, `CUP` the Cuban peso.
        from: unit_of(from).and_then(|from| find(UNITS, from).or_else(|| self::currency(from))),
        to: unit.or(currency),
        money: currency.is_some(),
    })
}

/// The case as typed counts, since `Mb` and `MB` differ, except in words long
/// enough not to be symbols.
fn find(table: &[(&'static str, &str)], unit: &str) -> Option<&'static str> {
    let same = |word: &str| word == unit || word.len() >= 5 && word.eq_ignore_ascii_case(unit);
    table
        .iter()
        .find(|(_, words)| words.split(' ').any(same))
        .map(|(name, _)| *name)
}

fn currency(unit: &str) -> Option<&'static str> {
    let code = CURRENCY_WORDS
        .iter()
        .find(|(word, _)| word.eq_ignore_ascii_case(unit))
        .map_or(unit, |(_, code)| code);
    CURRENCIES
        .lines()
        .filter_map(|line| line.split_once(' '))
        .find(|(known, _)| known.eq_ignore_ascii_case(code))
        .map(|(_, name)| name)
}

/// The unit in `34 rsd`, `(2+3) ft` or `$34`; `None` for `1/s`, whose unit
/// is not seconds.
fn unit_of(side: &str) -> Option<&str> {
    let number = |c: char| c.is_ascii_digit() || " .,_+-*/^()".contains(c);
    let unit = side.trim_start_matches(number);
    let amount = side[..side.len() - unit.len()].trim_end();
    if amount.is_empty() {
        return Some(unit.trim_end_matches(number));
    }
    amount
        .ends_with(|c: char| c.is_ascii_digit() || c == ')')
        .then_some(unit)
}

fn base_of(number: &str) -> Option<&'static str> {
    let all = |s: &str, radix| !s.is_empty() && s.chars().all(|c| c.is_digit(radix));
    let lower = number.to_ascii_lowercase();
    for (prefix, radix, name) in [
        ("0x", 16, "Hexadecimal"),
        ("0b", 2, "Binary"),
        ("0o", 8, "Octal"),
    ] {
        if let Some(digits) = lower.strip_prefix(prefix) {
            return all(digits, radix).then_some(name);
        }
    }
    all(number, 10).then_some("Decimal")
}

#[cfg(test)]
mod tests {
    use super::*;

    struct OneToOne;

    impl fend_core::ExchangeRateFnV2 for OneToOne {
        /// A rate of its own for each code, so two never pass as one.
        fn relative_to_base_currency(
            &self,
            currency: &str,
            _: &fend_core::ExchangeRateFnV2Options,
        ) -> Result<f64, Box<dyn std::error::Error + Send + Sync + 'static>> {
            Ok(currency
                .bytes()
                .fold(1.0, |rate, b| rate * 32.0 + f64::from(b - b'A')))
        }
    }

    fn fend(query: &str) -> Result<String, String> {
        let mut context = fend_core::Context::new();
        context.set_exchange_rate_handler_v2(OneToOne);
        fend_core::evaluate(query, &mut context).map(|r| r.get_main_result().to_string())
    }

    fn is_one(unit: &str, canonical: &str) -> Result<bool, String> {
        let result = fend(&format!("1 {unit} to {canonical}"))?;
        let result = result.trim_start_matches("approx. ");
        Ok(result.starts_with("1 ") || result == format!("1{canonical}"))
    }

    /// A name must never be wrong, in any case fend reads the unit in.
    #[test]
    fn every_unit_is_what_fend_reads() {
        let mut wrong = Vec::new();
        for (name, words) in UNITS {
            let canonical = words.split(' ').next().unwrap();
            for word in words.split(' ') {
                if is_one(word, canonical) != Ok(true) {
                    wrong.push(format!(
                        "{word} is not {name}: {:?}",
                        fend(&format!("1 {word} to {canonical}"))
                    ));
                }
                for typed in [word.to_lowercase(), word.to_uppercase()] {
                    let Some(shown) = find(UNITS, &typed) else {
                        continue;
                    };
                    let words = UNITS.iter().find(|(name, _)| *name == shown).unwrap().1;
                    let canonical = words.split(' ').next().unwrap();
                    if is_one(&typed, canonical) == Ok(false) {
                        wrong.push(format!("{typed} is not {shown}"));
                    }
                }
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    #[test]
    fn every_currency_is_one_fend_knows() {
        for line in CURRENCIES.lines() {
            let (code, name) = line.split_once(' ').unwrap();
            assert_eq!(code.len(), 3, "{line}");
            assert!(!name.trim().is_empty(), "{line}");
            assert_eq!(is_one(code, code), Ok(true), "{line}");
        }
        for (word, code) in CURRENCY_WORDS {
            assert_eq!(is_one(word, code), Ok(true), "{word}");
            assert!(currency(word).is_some(), "{word}");
        }
    }

    #[test]
    fn both_sides_are_named() {
        for (query, from, to) in [
            (
                "34rsd to bam",
                "Serbian Dinar",
                "Bosnia-Herzegovina Convertible Mark",
            ),
            ("$34 in EUR", "US Dollar", "Euro"),
            ("5 ft to cm", "Feet", "Centimeters"),
            ("5 inch in cm", "Inches", "Centimeters"),
            ("1/2 cup to ml", "Cups", "Milliliters"),
            ("5 CUP to eur", "Cuban Peso", "Euro"),
            ("(2+3) * 2 km to mi", "Kilometers", "Miles"),
            ("100 Mb to MB", "Megabits", "Megabytes"),
            ("0xff to binary", "Hexadecimal", "Binary"),
            ("255 to hex", "Decimal", "Hexadecimal"),
            ("5 ft 3 in to cm", "-", "Centimeters"),
            ("1/s to Hz", "-", "-"),
            ("5 eur/h to usd/day", "-", "-"),
        ] {
            let names = names(query).unwrap();
            assert_eq!(
                (names.from.unwrap_or("-"), names.to.unwrap_or("-")),
                (from, to),
                "{query}"
            );
        }
        for query in ["2+2", "", "to", "in cm", "5 ft to", "sqrt 2", "é to"] {
            assert!(names(query).is_none(), "{query}");
        }
    }

    #[test]
    fn the_connector_is_the_last_word_between_two_sides() {
        for (text, before) in [("5 in to cm", "5 in "), ("5  ft  IN in", "5  ft  ")] {
            assert_eq!(connector(text).map(|c| &text[..c.start]), Some(before));
        }
    }
}
