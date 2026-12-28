use crate::Error;

// Wokwi lists the available sizes at https://docs.wokwi.com/getting-started/supported-hardware.
// Current diagrams use 63t.a and tp.50 (https://wokwi.com/projects/479867791563476993);
// the older feature record gives 60 rows instead (https://github.com/wokwi/wokwi-features/issues/434).
pub(crate) fn is_kind(kind: &str) -> bool {
    matches!(
        kind,
        "wokwi-breadboard" | "wokwi-breadboard-half" | "wokwi-breadboard-mini"
    )
}

pub(crate) fn group(kind: &str, pin: &str) -> Result<String, Error> {
    let (columns, rail_holes) = match kind {
        "wokwi-breadboard" => (63, Some(50)),
        "wokwi-breadboard-half" => (30, Some(25)),
        "wokwi-breadboard-mini" => (17, None),
        _ => return Err(Error::BadPin(pin.to_owned())),
    };
    let Some((position, row)) = pin.split_once('.') else {
        return Err(Error::BadPin(pin.to_owned()));
    };

    if let Some(rail_holes) = rail_holes
        && matches!(position, "tp" | "tn" | "bp" | "bn")
    {
        let valid = row
            .parse::<usize>()
            .ok()
            .is_some_and(|hole| (1..=rail_holes).contains(&hole));
        if !valid {
            return Err(Error::BadPin(pin.to_owned()));
        }
        return Ok(format!("rail:{position}"));
    }

    let Some((number, half)) = position.split_at_checked(position.len().saturating_sub(1)) else {
        return Err(Error::BadPin(pin.to_owned()));
    };
    let column = number
        .parse::<usize>()
        .ok()
        .filter(|column| (1..=columns).contains(column))
        .ok_or_else(|| Error::BadPin(pin.to_owned()))?;
    let row = row.as_bytes();
    if row.len() != 1 {
        return Err(Error::BadPin(pin.to_owned()));
    }
    let row = row[0];
    let valid = match half {
        "t" => (b'a'..=b'e').contains(&row),
        "b" => (b'f'..=b'j').contains(&row),
        _ => false,
    };
    if !valid {
        return Err(Error::BadPin(pin.to_owned()));
    }
    Ok(format!("column:{column}:{half}"))
}
