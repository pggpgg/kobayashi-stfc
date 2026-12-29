//! Bitmask tags for NPC hostiles, used to gate ship hull abilities (e.g. Borg Sphere vs Conqueror Borg).

/// Conqueror Borg Suppressor / Obliterator and related Update 89 hostiles.
pub const HOSTILE_TAG_MASK_CONQUEROR_BORG: u32 = 1 << 0;
/// [`crate::combat::conqueror_borg_beams`] — Conqueror Borg Suppressor family (`loca_id` 89050–89052).
pub const HOSTILE_TAG_MASK_CONQUEROR_BORG_SUPPRESSOR: u32 = 1 << 1;
/// [`crate::combat::conqueror_borg_beams`] — Conqueror Borg Obliterator family (`loca_id` 89053–89055).
pub const HOSTILE_TAG_MASK_CONQUEROR_BORG_OBLITERATOR: u32 = 1 << 2;

/// Aggregation faction hostiles (faction `loca_id` 82001); hyperthermic decay + Recon Locus stabilizer.
pub const HOSTILE_TAG_MASK_AGGREGATION_HOSTILE: u32 = 1 << 3;
/// Gorn Hunter hostiles (Pteran, Acrocanth, Macronyx — `loca_id` 65100–65102); Gorn Eviscerator Hunt the Hunters.
pub const HOSTILE_TAG_MASK_GORN_HUNTER: u32 = 1 << 4;
/// Breen Warship family (Warship, Elite, Primarch — `loca_id` 80600–80602); U.S.S. Vengeance Advanced Sabotage.
pub const HOSTILE_TAG_MASK_BREEN_WARSHIP: u32 = 1 << 5;
/// Texas-class NPCs. Native Monaveen buff 49906243 gates on hull faction 2796195869.
pub const HOSTILE_TAG_MASK_TEXAS_CLASS: u32 = 1 << 6;
/// Xindi-Aquatic hostile faction. Reptilians and other Xindi use different native ids.
pub const HOSTILE_TAG_MASK_XINDI_AQUATIC: u32 = 1 << 7;
/// Augment Exile [WOK] hostile faction (`faction.id` 1306860549, `loca_id` 78000):
/// Hijacked D3/D7/Legionary/Mayflower and DY-200-class; U.S.S. Reliant counter gates.
pub const HOSTILE_TAG_MASK_AUGMENT_EXILE: u32 = 1 << 8;
/// Starfleet Academy [ACAD] hostile faction (`faction.id` 2074216339, `loca_id` 90000):
/// Academy Training/Combat Drones and Repair Drones (Academy Space + Duo Wave Defense);
/// Starfleet Academy Remote Campus Critical Mitigation gate.
pub const HOSTILE_TAG_MASK_ACADEMY: u32 = 1 << 9;
pub const HOSTILE_TAG_MASK_POLARON_SOLO_SQUADRON: u32 = 1 << 10;
pub const HOSTILE_TAG_MASK_POLARON_RAID_SQUADRON: u32 = 1 << 11;
/// Q-Continuum [QC] hostile faction (`faction.id` 4_145_760_809, `loca_id` 72000):
/// Assimilated Q-Trial hostiles, Borg Type 03.0–03.2 Solo Armadas, and Borg Polygon 1.0–1.2
/// Group Armadas; S.S. Revenant `Laid to Rest` and `Collective's Bane` gate.
pub const HOSTILE_TAG_MASK_Q_CONTINUUM: u32 = 1 << 12;

/// The ship_name rows in translations-ships.json distinguish these targets from
/// other FKR Armadas. Only the named Raid triples are known, not the intervening IDs.
pub fn polaron_squadron_tag(loca_id: Option<u64>) -> Option<&'static str> {
    match loca_id? {
        97_100..=97_102 => Some("polaron_solo_squadron"),
        97_200..=97_202 | 97_210..=97_212 | 97_220..=97_222 | 97_300..=97_302 => {
            Some("polaron_raid_squadron")
        }
        _ => None,
    }
}

/// Native faction ids are a stable gate even when a legacy normalized row has no tags.
pub fn mask_from_native_faction(faction_id: i64) -> u32 {
    match faction_id {
        2_796_195_869 => HOSTILE_TAG_MASK_TEXAS_CLASS,
        2_745_774_076 => HOSTILE_TAG_MASK_XINDI_AQUATIC,
        1_306_860_549 => HOSTILE_TAG_MASK_AUGMENT_EXILE,
        2_074_216_339 => HOSTILE_TAG_MASK_ACADEMY,
        4_145_760_809 => HOSTILE_TAG_MASK_Q_CONTINUUM,
        _ => 0,
    }
}

/// Map a single data slug (from `ShipAbility` / hostile JSON) to one bit, if known.
pub fn hostile_tag_mask_for_slug(slug: &str) -> Option<u32> {
    let s = slug.trim().to_lowercase().replace('-', "_");
    match s.as_str() {
        "conqueror_borg" => Some(HOSTILE_TAG_MASK_CONQUEROR_BORG),
        "conqueror_borg_suppressor" => Some(HOSTILE_TAG_MASK_CONQUEROR_BORG_SUPPRESSOR),
        "conqueror_borg_obliterator" => Some(HOSTILE_TAG_MASK_CONQUEROR_BORG_OBLITERATOR),
        "aggregation_hostile" => Some(HOSTILE_TAG_MASK_AGGREGATION_HOSTILE),
        "gorn_hunter" => Some(HOSTILE_TAG_MASK_GORN_HUNTER),
        "breen_warship" => Some(HOSTILE_TAG_MASK_BREEN_WARSHIP),
        "texas_class" => Some(HOSTILE_TAG_MASK_TEXAS_CLASS),
        "xindi_aquatic" => Some(HOSTILE_TAG_MASK_XINDI_AQUATIC),
        "augment_exile" => Some(HOSTILE_TAG_MASK_AUGMENT_EXILE),
        "academy_hostile" | "academy" => Some(HOSTILE_TAG_MASK_ACADEMY),
        "polaron_solo_squadron" => Some(HOSTILE_TAG_MASK_POLARON_SOLO_SQUADRON),
        "polaron_raid_squadron" => Some(HOSTILE_TAG_MASK_POLARON_RAID_SQUADRON),
        "q_continuum" => Some(HOSTILE_TAG_MASK_Q_CONTINUUM),
        _ => None,
    }
}

/// OR together all tag bits from `hostile_tags` on a [`crate::data::hostile::HostileRecord`].
/// Unknown slugs are ignored so forward-compatible data does not break loading.
pub fn mask_from_slugs(slugs: &[String]) -> u32 {
    let mut m = 0u32;
    for s in slugs {
        if let Some(b) = hostile_tag_mask_for_slug(s) {
            m |= b;
        }
    }
    m
}

/// Bits that must all be set on the defender mask for a gated ability to fire.
/// Returns `None` if any required slug is unknown (caller should drop the ability).
pub fn required_mask_from_condition_slugs(slugs: &[String]) -> Option<u32> {
    let mut bits = 0u32;
    for s in slugs {
        bits |= hostile_tag_mask_for_slug(s)?;
    }
    Some(bits)
}
