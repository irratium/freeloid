use super::*;

pub(in crate::audio) fn apply_expression_graph_phonemes(
    project: &Project,
    track: &crate::model::Track,
    part: &VoicePart,
    notes: &[Note],
    axis: &TimeAxis,
    timings: &[PhoneTiming],
    groups: &mut [PhonemeGroup],
) {
    if timings.len() != groups.len() {
        return;
    }
    let Some(renderer) = track
        .engine_settings
        .renderer
        .as_deref()
        .filter(|renderer| !renderer.is_empty())
    else {
        return;
    };
    let slot = if renderer.starts_with("WORLDLINE-") {
        "WORLDLINE-R"
    } else {
        renderer
    };
    let graph_id = track
        .engine_settings
        .expression_graph
        .as_deref()
        .or_else(|| {
            project
                .default_expression_graphs
                .get(slot)
                .map(String::as_str)
        });
    let Some(graph) = graph_id.and_then(|id| {
        project
            .expression_graphs
            .iter()
            .find(|graph| graph.id == id)
    }) else {
        return;
    };
    if graph.renderer.as_deref().is_none_or(|renderer| {
        let graph_slot = if renderer.starts_with("WORLDLINE-") {
            "WORLDLINE-R"
        } else {
            renderer
        };
        graph_slot != slot
    }) {
        return;
    }
    let driven_descriptor = |abbr: &str| {
        track
            .expression_descriptors
            .iter()
            .find(|descriptor| descriptor.abbr == abbr)
            .or_else(|| project.expression_descriptors.get(abbr))
            .filter(|descriptor| {
                descriptor.type_code == 0
                    && !matches!(abbr, "alt" | "shft" | "vel")
                    && (descriptor.is_flag
                        || descriptor
                            .flag
                            .as_deref()
                            .is_some_and(|flag| !flag.is_empty())
                        || matches!(
                            abbr,
                            "dyn"
                                | "pitd"
                                | "clr"
                                | "clry"
                                | "xsy"
                                | "eng"
                                | "vel"
                                | "vol"
                                | "atk"
                                | "dec"
                                | "mod"
                                | "modp"
                                | "dir"
                                | "shft"
                                | "genc"
                                | "tenc"
                                | "brec"
                                | "voic"
                                | "grwc"
                        ))
            })
    };
    let mut outputs = Vec::new();
    let mut output_names = HashSet::new();
    for node in graph
        .nodes
        .iter()
        .filter(|node| node.node_type == "phoneme_output")
    {
        let Some(abbr) = node.parameters.get("abbr") else {
            return;
        };
        outputs.push((abbr.clone(), node.id));
    }
    if outputs.is_empty() || groups.is_empty() {
        return;
    }
    let node_by_id = graph
        .nodes
        .iter()
        .map(|node| (node.id, node))
        .collect::<HashMap<_, _>>();
    if node_by_id.len() != graph.nodes.len() {
        return;
    }
    let ports = |node_type: &str| -> Option<(&'static [&'static str], &'static [&'static str])> {
        Some(match node_type {
            "constant" | "curve_input" | "phoneme_input" | "pitch_input" | "lfo" | "time"
            | "note_position" | "note_envelope" => (&[][..], &["out"][..]),
            "random_range" => (&["min", "max"][..], &["out"][..]),
            "curve_output" | "phoneme_output" | "pitch_output" => (&["value"][..], &[][..]),
            "masked_curve_input" => (&["fallback"][..], &["value", "mask"][..]),
            "add" | "subtract" | "multiply" | "divide" | "min" | "max" | "and" | "or"
            | "compare" => (&["a", "b"][..], &["out"][..]),
            "mix" => (&["a", "b", "factor"][..], &["out"][..]),
            "if_else" => (&["condition", "then", "else"][..], &["out"][..]),
            "smooth" | "abs" | "map_range" | "clamp" | "not" => (&["value"][..], &["out"][..]),
            "slew" => (&["value", "speed"][..], &["out"][..]),
            "phrase_notes" => (&[][..], &["index", "count"][..]),
            _ => return None,
        })
    };
    let mut incoming = HashMap::<(i32, String), (i32, Option<String>)>::new();
    let mut pitch_ids = HashSet::new();
    let mut curve_ids = HashSet::new();
    for node in &graph.nodes {
        let Some((_, _)) = ports(&node.node_type) else {
            return;
        };
        if matches!(
            node.node_type.as_str(),
            "curve_input"
                | "masked_curve_input"
                | "curve_output"
                | "phoneme_input"
                | "phoneme_output"
        ) && node.parameters.get("abbr").is_none_or(String::is_empty)
        {
            return;
        }
        if node.node_type == "pitch_input"
            && !matches!(
                node.parameters.get("source").map(String::as_str),
                None | Some("pitch_bend" | "vibrato" | "mod_plus" | "notes")
            )
        {
            return;
        }
        match node.node_type.as_str() {
            "pitch_output" => {
                if !pitch_ids.insert("pitch".to_owned()) {
                    return;
                }
            }
            "curve_output" => {
                let Some(abbr) = node.parameters.get("abbr") else {
                    return;
                };
                if !curve_ids.insert(abbr.clone()) {
                    return;
                }
            }
            "phoneme_output" => {
                let Some(abbr) = node.parameters.get("abbr") else {
                    return;
                };
                if !output_names.insert(abbr.clone()) {
                    return;
                }
            }
            _ => {}
        }
    }
    for link in &graph.links {
        let (Some(from), Some(to), Some(to_port)) = (
            node_by_id.get(&link.from),
            node_by_id.get(&link.to),
            link.to_port.as_ref(),
        ) else {
            return;
        };
        let (Some((_, from_ports)), Some((to_ports, _))) =
            (ports(&from.node_type), ports(&to.node_type))
        else {
            return;
        };
        if !from_ports.contains(&link.from_port.as_deref().unwrap_or("out"))
            || !to_ports.contains(&to_port.as_str())
            || incoming
                .insert(
                    (link.to, to_port.clone()),
                    (link.from, link.from_port.clone()),
                )
                .is_some()
        {
            return;
        }
    }
    let mut cycle_states = HashMap::new();
    let mut cycle_order = Vec::new();
    if node_by_id
        .keys()
        .any(|id| !visit_phoneme_graph(*id, &incoming, &mut cycle_states, &mut cycle_order))
    {
        return;
    }
    outputs.retain(|(_, id)| incoming.contains_key(&(*id, "value".to_owned())));
    outputs.retain(|(abbr, _)| driven_descriptor(abbr).is_some());
    if outputs.is_empty() {
        return;
    }
    let roots = outputs.iter().map(|(_, id)| *id).collect::<Vec<_>>();
    let mut state = HashMap::<i32, u8>::new();
    let mut order = Vec::new();
    fn visit_phoneme_graph(
        id: i32,
        incoming: &HashMap<(i32, String), (i32, Option<String>)>,
        state: &mut HashMap<i32, u8>,
        order: &mut Vec<i32>,
    ) -> bool {
        match state.get(&id).copied() {
            Some(1) => return false,
            Some(2) => return true,
            _ => {}
        }
        state.insert(id, 1);
        for source in incoming
            .iter()
            .filter_map(|((target, _), (source, _))| (*target == id).then_some(*source))
        {
            if !visit_phoneme_graph(source, incoming, state, order) {
                return false;
            }
        }
        state.insert(id, 2);
        order.push(id);
        true
    }
    for root in roots {
        if !visit_phoneme_graph(root, &incoming, &mut state, &mut order) {
            return;
        }
    }
    let mut note_to_phrase = vec![None::<(usize, usize)>; groups.len()];
    let mut phrase_start = 0;
    while phrase_start < groups.len() {
        let mut phrase_end = phrase_start + 1;
        while phrase_end < groups.len() {
            if timings[phrase_end - 1].end_tick != timings[phrase_end].start_tick {
                break;
            }
            phrase_end += 1;
        }
        let mut phrase_notes = groups[phrase_start..phrase_end]
            .iter()
            .flat_map(|group| group.notes.clone())
            .collect::<Vec<_>>();
        phrase_notes.sort_unstable();
        phrase_notes.dedup();
        for index in phrase_start..phrase_end {
            let note_index = groups[index].notes.start;
            note_to_phrase[index] = phrase_notes
                .iter()
                .position(|&candidate| candidate == note_index)
                .map(|position| (position, phrase_notes.len()));
        }
        phrase_start = phrase_end;
    }
    let ticks = groups
        .iter()
        .filter_map(|group| {
            notes
                .get(group.notes.start)
                .map(|note| note.position.saturating_add(group.offset))
        })
        .collect::<Vec<_>>();
    if ticks.len() != groups.len() {
        return;
    }
    let mut values = HashMap::<i32, Vec<Vec<f32>>>::new();
    for id in order {
        let Some(node) = node_by_id.get(&id) else {
            return;
        };
        let param = |name: &str, default: f32| {
            node.parameters
                .get(name)
                .and_then(|value| value.parse::<f32>().ok())
                .filter(|value| value.is_finite())
                .unwrap_or(default)
        };
        let input = |port: &str, default: f32, values: &HashMap<i32, Vec<Vec<f32>>>| {
            incoming
                .get(&(id, port.to_owned()))
                .and_then(|(source, source_port)| {
                    let source_node = node_by_id.get(source)?;
                    let output_index =
                        match (source_node.node_type.as_str(), source_port.as_deref()) {
                            ("masked_curve_input", Some("mask"))
                            | ("phrase_notes", Some("count")) => 1,
                            _ => 0,
                        };
                    values.get(source)?.get(output_index).cloned()
                })
                .unwrap_or_else(|| vec![param(port, default); ticks.len()])
        };
        let mut second = None;
        let out = match node.node_type.as_str() {
            "constant" => vec![param("value", 0.); ticks.len()],
            "curve_input" => {
                let abbr = node
                    .parameters
                    .get("abbr")
                    .map(String::as_str)
                    .unwrap_or("");
                let default = track
                    .expression_descriptors
                    .iter()
                    .find(|d| d.abbr == abbr)
                    .or_else(|| project.expression_descriptors.get(abbr))
                    .map_or(0., |d| d.default_value);
                ticks
                    .iter()
                    .map(|tick| {
                        part.curves
                            .get(abbr)
                            .filter(|curve| !curve.0.is_empty())
                            .map_or(default, |curve| curve.sample(*tick))
                    })
                    .collect()
            }
            "masked_curve_input" => {
                let abbr = node
                    .parameters
                    .get("abbr")
                    .map(String::as_str)
                    .unwrap_or("");
                let fallback = input("fallback", 0., &values);
                let mut data = Vec::with_capacity(ticks.len());
                let mut mask = Vec::with_capacity(ticks.len());
                for (index, tick) in ticks.iter().enumerate() {
                    if let Some(value) = part.masked_curve(abbr, *tick) {
                        data.push(value);
                        mask.push(1.);
                    } else {
                        data.push(fallback[index]);
                        mask.push(0.);
                    }
                }
                second = Some(mask);
                data
            }
            "phoneme_input" => {
                let abbr = node
                    .parameters
                    .get("abbr")
                    .map(String::as_str)
                    .unwrap_or("");
                let default = track
                    .expression_descriptors
                    .iter()
                    .find(|d| d.abbr == abbr)
                    .or_else(|| project.expression_descriptors.get(abbr))
                    .map_or(0., |d| d.default_value);
                groups
                    .iter()
                    .zip(&ticks)
                    .map(|(group, _)| {
                        notes
                            .get(group.notes.start)
                            .and_then(|note| group.expression_without_graph(note, abbr))
                            .unwrap_or(default)
                    })
                    .collect()
            }
            "time" => {
                let beat = node
                    .parameters
                    .get("unit")
                    .is_some_and(|unit| unit == "beat");
                ticks
                    .iter()
                    .map(|tick| {
                        if beat {
                            part.position.saturating_add(*tick) as f32
                                / crate::model::TICKS_PER_QUARTER as f32
                        } else {
                            (axis.ms(part.position.saturating_add(*tick) as f64) / 1000.) as f32
                        }
                    })
                    .collect()
            }
            // UTAU evaluates per-phoneme outputs with a GraphContext that
            // has no phrase pitch, so pitch inputs resolve to zero here.
            "pitch_input" => vec![0.; ticks.len()],
            "phrase_notes" => {
                let indices = note_to_phrase
                    .iter()
                    .map(|value| value.map_or(-1., |(index, _)| index as f32))
                    .collect::<Vec<_>>();
                second = Some(
                    note_to_phrase
                        .iter()
                        .map(|value| value.map_or(0., |(_, count)| count as f32))
                        .collect(),
                );
                indices
            }
            "note_position" => ticks
                .iter()
                .map(|tick| {
                    notes
                        .iter()
                        .find(|note| note.position <= *tick && *tick < note.end())
                        .map_or(0., |note| {
                            (*tick - note.position) as f32 / note.duration.max(1) as f32
                        })
                })
                .collect(),
            "note_envelope" => {
                let attack = param("attack_ms", 0.) as f64;
                let release = param("release_ms", 0.) as f64;
                ticks
                    .iter()
                    .map(|tick| {
                        let absolute = part.position.saturating_add(*tick);
                        let Some(note) = part
                            .notes
                            .iter()
                            .find(|note| note.position <= *tick && *tick < note.end())
                        else {
                            return 0.;
                        };
                        let now = axis.ms(absolute as f64);
                        let start = axis.ms(part.position.saturating_add(note.position) as f64);
                        let end = axis.ms(part.position.saturating_add(note.end()) as f64);
                        let mut value: f64 = 1.;
                        if attack > 0. {
                            value = value.min((now - start) / attack);
                        }
                        if release > 0. {
                            value = value.min((end - now) / release);
                        }
                        value.clamp(0., 1.) as f32
                    })
                    .collect()
            }
            "lfo" => {
                let rate = param("rate", 5.).max(0.) as f64;
                let phase = param("phase", 0.) as f64;
                let amp = param("amplitude", 1.);
                let offset = param("offset", 0.);
                let beat = node
                    .parameters
                    .get("unit")
                    .is_some_and(|unit| unit == "beat");
                let shape = node
                    .parameters
                    .get("shape")
                    .map(String::as_str)
                    .unwrap_or("sine");
                ticks
                    .iter()
                    .map(|tick| {
                        let absolute = part.position.saturating_add(*tick);
                        let cycles = if beat {
                            absolute as f64 / crate::model::TICKS_PER_QUARTER as f64 * rate
                        } else {
                            axis.ms(absolute as f64) / 1000. * rate
                        };
                        let p = (cycles + phase).rem_euclid(1.);
                        let wave = match shape {
                            "triangle" => 1. - 4. * (p - 0.5).abs(),
                            "square" => {
                                if p < 0.5 {
                                    1.
                                } else {
                                    -1.
                                }
                            }
                            "saw" => 2. * p - 1.,
                            _ => (std::f64::consts::TAU * (cycles + phase)).sin(),
                        };
                        offset + amp * wave as f32
                    })
                    .collect()
            }
            "random_range" => {
                let lo = input("min", 0., &values);
                let hi = input("max", 1., &values);
                let rate = param("rate", 5.).max(0.) as f64;
                let seed = node
                    .parameters
                    .get("seed")
                    .and_then(|value| value.parse::<i32>().ok())
                    .unwrap_or(0);
                let beat = node
                    .parameters
                    .get("unit")
                    .is_some_and(|unit| unit == "beat");
                ticks
                    .iter()
                    .zip(lo)
                    .zip(hi)
                    .map(|((tick, lo), hi)| {
                        let time = if beat {
                            part.position.saturating_add(*tick) as f64
                                / crate::model::TICKS_PER_QUARTER as f64
                        } else {
                            axis.ms(part.position.saturating_add(*tick) as f64) / 1000.
                        };
                        let mut r = (time * rate).floor() as i64 as u64;
                        r = r
                            .wrapping_add((seed as u32 as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15))
                            .wrapping_add(0x9E37_79B9_7F4A_7C15);
                        r = (r ^ (r >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
                        r = (r ^ (r >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
                        r ^= r >> 31;
                        let u = (r >> 11) as f64 / 9_007_199_254_740_992.;
                        lo.min(hi) + (lo.max(hi) - lo.min(hi)) * u as f32
                    })
                    .collect()
            }
            "add" | "subtract" | "multiply" | "divide" | "min" | "max" | "and" | "or"
            | "compare" => {
                let a = input(
                    "a",
                    if node.node_type == "multiply" { 1. } else { 0. },
                    &values,
                );
                let b = input(
                    "b",
                    if matches!(node.node_type.as_str(), "multiply" | "divide") {
                        1.
                    } else {
                        0.
                    },
                    &values,
                );
                let op = node
                    .parameters
                    .get("operator")
                    .map(String::as_str)
                    .unwrap_or("less");
                a.iter()
                    .zip(b)
                    .map(|(a, b)| match node.node_type.as_str() {
                        "subtract" => a - b,
                        "multiply" => a * b,
                        "divide" => {
                            if b == 0. {
                                0.
                            } else {
                                a / b
                            }
                        }
                        "min" => a.min(b),
                        "max" => a.max(b),
                        "and" => {
                            if *a != 0. && b != 0. {
                                1.
                            } else {
                                0.
                            }
                        }
                        "or" => {
                            if *a != 0. || b != 0. {
                                1.
                            } else {
                                0.
                            }
                        }
                        "compare" => {
                            let yes = match op {
                                "less_equal" => *a <= b,
                                "greater" => *a > b,
                                "greater_equal" => *a >= b,
                                "equal" => *a == b,
                                "not_equal" => *a != b,
                                _ => *a < b,
                            };
                            if yes { 1. } else { 0. }
                        }
                        _ => a + b,
                    })
                    .collect()
            }
            "mix" => {
                let a = input("a", 0., &values);
                let b = input("b", 0., &values);
                let f = input("factor", 0.5, &values);
                a.iter()
                    .zip(b)
                    .zip(f)
                    .map(|((a, b), f)| a + (b - a) * f.clamp(0., 1.))
                    .collect()
            }
            "if_else" => {
                let c = input("condition", 0., &values);
                let a = input("then", 1., &values);
                let b = input("else", 0., &values);
                c.iter()
                    .zip(a)
                    .zip(b)
                    .map(|((c, a), b)| if *c != 0. { a } else { b })
                    .collect()
            }
            "abs" => input("value", 0., &values)
                .into_iter()
                .map(f32::abs)
                .collect(),
            "not" => input("value", 0., &values)
                .into_iter()
                .map(|value| if value == 0. { 1. } else { 0. })
                .collect(),
            "map_range" => {
                let min = param("in_min", 0.);
                let max = param("in_max", 1.);
                let omin = param("out_min", 0.);
                let omax = param("out_max", 1.);
                let clamp = node
                    .parameters
                    .get("clamp")
                    .is_some_and(|value| value == "true" || value == "1");
                input("value", 0., &values)
                    .into_iter()
                    .map(|x| {
                        let mut y = if min == max {
                            omin
                        } else {
                            omin + (x - min) * (omax - omin) / (max - min)
                        };
                        if clamp {
                            y = y.clamp(omin.min(omax), omin.max(omax));
                        }
                        y
                    })
                    .collect()
            }
            "clamp" => {
                let min = param("min", f32::NEG_INFINITY);
                let max = param("max", f32::INFINITY);
                input("value", 0., &values)
                    .into_iter()
                    .map(|x| min.max(max.min(x)))
                    .collect()
            }
            "smooth" => {
                let mut data = input("value", 0., &values);
                let attack = param("attack_ms", 20.) as f64;
                let release = param("release_ms", 20.) as f64;
                for i in 1..data.len() {
                    let dt = (axis.ms(part.position.saturating_add(ticks[i]) as f64)
                        - axis.ms(part.position.saturating_add(ticks[i - 1]) as f64))
                    .max(0.);
                    let tau = if data[i] > data[i - 1] {
                        attack
                    } else {
                        release
                    };
                    let amt = if tau > 0. { 1. - (-dt / tau).exp() } else { 1. };
                    data[i] =
                        (data[i - 1] as f64 + (data[i] as f64 - data[i - 1] as f64) * amt) as f32;
                }
                data
            }
            "slew" => {
                let target = input("value", 0., &values);
                let speed = input("speed", 100., &values);
                let cubic = node
                    .parameters
                    .get("easing")
                    .is_some_and(|value| value == "cubic");
                let mut result = vec![0.; target.len()];
                if !result.is_empty() {
                    let (mut start, mut dest, mut progress, mut velocity, mut tangent) =
                        (target[0] as f64, target[0] as f64, 1., 0., 0.);
                    result[0] = target[0];
                    for i in 1..result.len() {
                        let rate = (speed[i] as f64).max(0.);
                        if target[i] as f64 != dest {
                            start = result[i - 1] as f64;
                            dest = target[i] as f64;
                            progress = 0.;
                            tangent = if rate > 0. {
                                (velocity * (dest - start).signum() * 1.5 / rate).clamp(0., 1.5)
                            } else {
                                0.
                            };
                        }
                        let dt = (axis.ms(part.position.saturating_add(ticks[i]) as f64)
                            - axis.ms(part.position.saturating_add(ticks[i - 1]) as f64))
                        .max(0.)
                            / 1000.;
                        let distance = (dest - start).abs();
                        progress = if distance == 0. {
                            1.
                        } else {
                            (progress + dt * rate / (distance * if cubic { 1.5 } else { 1. }))
                                .min(1.)
                        };
                        let t = if cubic {
                            progress * progress * (3. - 2. * progress)
                                + tangent * progress * (1. - progress) * (1. - progress)
                        } else {
                            progress
                        };
                        result[i] = (start + (dest - start) * t) as f32;
                        let slope = if cubic {
                            6. * progress * (1. - progress)
                                + tangent * (1. - 4. * progress + 3. * progress * progress)
                        } else {
                            1.
                        };
                        velocity = if progress >= 1. {
                            0.
                        } else {
                            (dest - start).signum() * rate * slope / if cubic { 1.5 } else { 1. }
                        }
                    }
                }
                result
            }
            "curve_output" | "phoneme_output" => input("value", 0., &values),
            _ => return,
        };
        let mut node_outputs = vec![out];
        if let Some(second) = second {
            node_outputs.push(second);
        }
        values.insert(id, node_outputs);
    }
    for (abbr, node_id) in outputs {
        let Some(descriptor) = driven_descriptor(&abbr) else {
            continue;
        };
        let Some(data) = values.get(&node_id).and_then(|values| values.first()) else {
            continue;
        };
        if data.len() != groups.len() || data.iter().any(|value| !value.is_finite()) {
            continue;
        }
        for (group, value) in groups.iter_mut().zip(data) {
            group
                .driven_expressions
                .insert(abbr.clone(), value.clamp(descriptor.min, descriptor.max));
        }
    }
}
