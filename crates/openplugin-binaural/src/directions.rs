// The measured directions carried by the crate, in data-file order.
//
// Shared with `examples/build_data.rs` through `include!`, so the writer and
// the reader cannot disagree about the order. Only roles that a
// `SpeakerLayout` really uses are here; the back pair appears twice because
// quad, 5.x and 6.1 use 110/250 degrees and 7.x and 9.x use 135/225 degrees.

/// Number of measured directions in each head's data file.
pub const DIRECTION_COUNT: usize = 18;

/// `(azimuth, elevation)` in whole degrees, counter-clockwise azimuth (90 is
/// left), in the order of the data files.
pub const DIRECTIONS: [(i32, i32); DIRECTION_COUNT] = [
    (0, 0),    // 0: FC, also a mono bus
    (30, 0),   // 1: FL
    (330, 0),  // 2: FR
    (60, 0),   // 3: FLW
    (300, 0),  // 4: FRW
    (90, 0),   // 5: SL
    (270, 0),  // 6: SR
    (110, 0),  // 7: BL without SL/SR (quad, 5.x, 6.1)
    (250, 0),  // 8: BR without SL/SR
    (135, 0),  // 9: BL with SL/SR (7.x, 9.x)
    (225, 0),  // 10: BR with SL/SR
    (180, 0),  // 11: BC
    (45, 45),  // 12: TFL
    (315, 45), // 13: TFR
    (90, 45),  // 14: TSL
    (270, 45), // 15: TSR
    (135, 45), // 16: TBL
    (225, 45), // 17: TBR
];
