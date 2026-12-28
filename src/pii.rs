//! Borrado de datos personales del texto extraído: correos, teléfonos,
//! DNI/NIE e IBAN. Cada aparición se sustituye por una marca (`<EMAIL>`,
//! `<TELEFONO>`, `<DNI>`, `<IBAN>`), para que el modelo no los memorice.
//!
//! DNI, NIE e IBAN se borran solo si su dígito o letra de control es válido:
//! así no se tocan números de expediente o referencias que se les parecen.
//! Los teléfonos siguen el formato español (9 cifras que empiezan por 6, 7, 8
//! o 9, con o sin `+34`) o el internacional con `+`.

use regex::Regex;
use std::sync::OnceLock;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    pub email: u32,
    pub phone: u32,
    pub id: u32,
    pub iban: u32,
}

impl Counts {
    pub fn total(&self) -> u32 {
        self.email + self.phone + self.id + self.iban
    }
}

struct Patterns {
    email: Regex,
    iban: Regex,
    id: Regex,
    phone_es: Regex,
    phone_intl: Regex,
}

fn patterns() -> &'static Patterns {
    static P: OnceLock<Patterns> = OnceLock::new();
    P.get_or_init(|| Patterns {
        email: Regex::new(r"(?i)(?-u:\b)[a-z0-9._%+-]+@[a-z0-9-]+(?:\.[a-z0-9-]+)*\.[a-z]{2,}(?-u:\b)").unwrap(),
        iban: Regex::new(r"(?i)(?-u:\b)([A-Z]{2}[0-9]{2})((?:[ ]?[A-Z0-9]{4}){3,7}(?:[ ]?[A-Z0-9]{1,3})?)(?-u:\b)")
            .unwrap(),
        id: Regex::new(r"(?i)(?-u:\b)(?:([XYZ])[- ]?)?([0-9]{7,8})[- ]?([A-Z])(?-u:\b)").unwrap(),
        // Sin puntos como separador: en español marcan los miles (700.000.000).
        phone_es: Regex::new(
            r"(?:(?:\+|(?-u:\b)00)34[ -]?)?(?-u:\b)(?:[6789][0-9]{8}|[6789][0-9]{2}[ -][0-9]{3}[ -][0-9]{3}|[6789][0-9]{2}(?:[ -][0-9]{2}){3}|[89][0-9][ -][0-9]{3}(?:[ -][0-9]{2}){2})(?-u:\b)",
        )
        .unwrap(),
        phone_intl: Regex::new(r"\+[1-9][0-9]{0,2}(?:[ -]?[0-9]{2,4}){2,5}(?-u:\b)").unwrap(),
    })
}

const DNI_LETTERS: &[u8; 23] = b"TRWAGMYFPDXBNJZSQVHLCKE";

/// ¿Es válido un DNI (8 cifras) o NIE (X/Y/Z + 7 cifras) con su letra?
pub fn valid_id(prefix: &str, digits: &str, letter: char) -> bool {
    let lead = match prefix.to_ascii_uppercase().as_str() {
        "" if digits.len() == 8 => "",
        "X" if digits.len() == 7 => "0",
        "Y" if digits.len() == 7 => "1",
        "Z" if digits.len() == 7 => "2",
        _ => return false,
    };
    let Ok(n) = format!("{lead}{digits}").parse::<u64>() else {
        return false;
    };
    DNI_LETTERS[(n % 23) as usize] as char == letter.to_ascii_uppercase()
}

/// Comprobación mod 97 de ISO 13616.
pub fn valid_iban(iban: &str) -> bool {
    let s: String = iban
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_ascii_uppercase();
    if !(15..=34).contains(&s.len()) || !s.chars().all(|c| c.is_ascii_alphanumeric()) {
        return false;
    }
    let (head, tail) = s.split_at(4);
    let mut rem: u64 = 0;
    for c in tail.chars().chain(head.chars()) {
        let v = c.to_digit(36).unwrap() as u64;
        rem = if v >= 10 {
            (rem * 100 + v) % 97
        } else {
            (rem * 10 + v) % 97
        };
    }
    rem == 1
}

/// Devuelve el texto sin datos personales y cuántos se borraron de cada tipo.
pub fn redact(text: &str) -> (String, Counts) {
    let p = patterns();
    let mut c = Counts::default();
    // Filtros previos baratos: sin `@` no hay correos; sin bastantes cifras no
    // hay teléfonos, DNI ni IBAN. Así casi ningún texto pasa por las regex.
    let digits = text.bytes().filter(u8::is_ascii_digit).count();
    let has_at = text.contains('@');
    let has_plus = text.contains('+');
    if !has_at && digits < 7 {
        return (text.to_string(), c);
    }

    let t: std::borrow::Cow<str> = if has_at {
        p.email.replace_all(text, |_: &regex::Captures| {
            c.email += 1;
            "<EMAIL>"
        })
    } else {
        std::borrow::Cow::Borrowed(text)
    };
    if digits < 7 {
        return (t.into_owned(), c);
    }
    let t = p.iban.replace_all(&t, |m: &regex::Captures| {
        if valid_iban(&m[0]) {
            c.iban += 1;
            "<IBAN>".to_string()
        } else {
            m[0].to_string()
        }
    });
    let t = p.id.replace_all(&t, |m: &regex::Captures| {
        let letter = m[3].chars().next().unwrap();
        let prefix = m.get(1).map_or("", |p| p.as_str());
        if valid_id(prefix, &m[2], letter) {
            c.id += 1;
            "<DNI>".to_string()
        } else {
            m[0].to_string()
        }
    });
    let t = p.phone_es.replace_all(&t, |_: &regex::Captures| {
        c.phone += 1;
        "<TELEFONO>"
    });
    let t = if has_plus {
        p.phone_intl.replace_all(&t, |_: &regex::Captures| {
            c.phone += 1;
            "<TELEFONO>"
        })
    } else {
        t
    };
    (t.into_owned(), c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dni_and_nie_letters() {
        assert!(valid_id("", "12345678", 'Z'));
        assert!(!valid_id("", "12345678", 'A'));
        assert!(valid_id("X", "1234567", 'L'));
        assert!(!valid_id("X", "12345678", 'L'));
    }

    #[test]
    fn iban_checksum() {
        assert!(valid_iban("ES91 2100 0418 4502 0005 1332"));
        assert!(!valid_iban("ES92 2100 0418 4502 0005 1332"));
        assert!(valid_iban("GB82WEST12345698765432"));
    }

    #[test]
    fn redacts_and_counts() {
        let (t, c) = redact(
            "Escribe a ana.garcia@ejemplo.es o llama al 612 345 678 o al +34 91 123 45 67. \
             DNI 12345678Z, NIE X-1234567-L, cuenta ES91 2100 0418 4502 0005 1332.",
        );
        assert_eq!(
            t,
            "Escribe a <EMAIL> o llama al <TELEFONO> o al <TELEFONO>. \
             DNI <DNI>, NIE <DNI>, cuenta <IBAN>."
        );
        assert_eq!(
            c,
            Counts {
                email: 1,
                phone: 2,
                id: 2,
                iban: 1
            }
        );
    }

    #[test]
    fn leaves_lookalikes_alone() {
        let s = "Expediente 12345678A, año 1998, página 123, 700.000.000 euros, \
                 ref. ES92 2100 0418 4502 0005 1332.";
        let (t, c) = redact(s);
        assert_eq!(t, s);
        assert_eq!(c.total(), 0);
    }
}
