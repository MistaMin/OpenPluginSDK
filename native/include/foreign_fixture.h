// SPDX-License-Identifier: MIT
// The state the old echo of docs/porting/juce.md saved, for the foreign state proofs of the VST3,
// Audio Unit and AAX shells over examples/foreign_state (Ported Echo): the magic number "VC2!",
// the length of an XML document (four bytes, little-endian), the document with one PARAM per
// parameter, and a zero byte. The old echo is made up and its states are made here byte by byte;
// no state a real plugin saved is in this repository. What of this shape was compared with a
// capture of a real plugin, and what was not, is written in examples/foreign_state/src/lib.rs.
// The expected values are written down, not read from the plugin.
#pragma once
#include <cstdint>
#include <string>
#include <utility>
#include <vector>

namespace foreign_fixture {
using Bytes = std::vector<uint8_t>;

// Ported Echo's parameters in order: time (ms), feedback (%), mix (%).
struct Values {
    double time, feedback, mix;
};
constexpr Values kDefaults{300.0, 35.0, 30.0};
// What the port holds after `old()`: the old delayTime is in seconds, 0.25 s is 250 ms.
constexpr Values kLoaded{250.0, 60.0, 45.0};
// A second old state, `old(kOtherXml)`.
constexpr Values kOther{500.0, 20.0, 80.0};

inline const std::string kXml =
    R"(<?xml version="1.0" encoding="UTF-8"?> <Echo><PARAM id="delayTime" value="0.25"/><PARAM id="feedback" value="60.0"/><PARAM id="mix" value="45.0"/></Echo>)";
inline const std::string kOtherXml =
    R"(<?xml version="1.0" encoding="UTF-8"?> <Echo><PARAM id="delayTime" value="0.5"/><PARAM id="feedback" value="20.0"/><PARAM id="mix" value="80.0"/></Echo>)";

inline Bytes old(const std::string& xml = kXml) {
    Bytes out{'V', 'C', '2', '!'};
    for (int shift = 0; shift < 32; shift += 8) out.push_back(static_cast<uint8_t>(xml.size() >> shift));
    out.insert(out.end(), xml.begin(), xml.end());
    out.push_back(0);
    return out;
}

inline std::string replaced(std::string text, const std::string& from, const std::string& to) {
    const size_t at = text.find(from);
    if (at != std::string::npos) text.replace(at, from.size(), to);
    return text;
}

// States the port must refuse, each with what is wrong with it. None is empty. Every cut is here
// but one: the reader needs the document and not the zero byte after it, so the state without its
// last byte is whole (`withoutLastByte`).
inline std::vector<std::pair<std::string, Bytes>> bad() {
    std::vector<std::pair<std::string, Bytes>> out;
    const Bytes good = old();
    for (size_t length = 1; length + 1 < good.size(); ++length) out.emplace_back("cut to " + std::to_string(length) + " bytes", Bytes(good.begin(), good.begin() + static_cast<long>(length)));
    out.emplace_back("a value that is not a number", old(replaced(kXml, "60.0", "6x.0")));
    out.emplace_back("NaN", old(replaced(kXml, "60.0", "NaN")));
    out.emplace_back("a missing PARAM", old(replaced(kXml, R"(<PARAM id="mix" value="45.0"/>)", "")));
    out.emplace_back("an unknown PARAM", old(replaced(kXml, "feedback", "width")));
    out.emplace_back("another plugin's document", old(R"(<?xml version="1.0"?><Chorus><PARAM id="rate" value="2"/><PARAM id="depth" value="3"/><PARAM id="blend" value="4"/></Chorus>)"));
    Bytes other = good;
    other[3] = '?';
    out.emplace_back("another magic number", other);
    other = good;
    other[4] -= 1;
    out.emplace_back("a length one too short", other);
    other = good;
    other[4] += 2;
    out.emplace_back("a length past the zero byte", other);
    Bytes noise(300);
    for (uint32_t i = 0; i < 300; ++i) noise[i] = static_cast<uint8_t>((i * 2654435761u) >> 24);
    out.emplace_back("bytes of no format", noise);
    return out;
}
inline Bytes withoutLastByte() {
    Bytes out = old();
    out.pop_back();
    return out;
}
// Bytes after the zero byte, as the old plugin's VST3 component state has them: not read.
inline Bytes withBytesAfter(const std::string& xml = kXml) {
    Bytes out = old(xml);
    const char more[] = "\0\0Private\0\1";
    out.insert(out.end(), more, more + sizeof more);
    return out;
}
}
