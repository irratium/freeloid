use super::*;

pub(in crate::audio) fn apply_expression_graph_pitch(
    project: &Project,
    track: &crate::model::Track,
    part: &VoicePart,
    notes: &[Note],
    groups: &[PhonemeGroup],
    timings: &[PhoneTiming],
    phrase_notes: std::ops::Range<usize>,
    axis: &TimeAxis,
    curve: &mut PhasePitchCurve,
) {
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
    if project.expression_graphs.is_empty() {
        return;
    }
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
    let Some(graph) = graph_id.and_then(|id| project.expression_graphs.iter().find(|g| g.id == id))
    else {
        return;
    };
    if graph.renderer.as_deref().is_none_or(|graph_renderer| {
        let graph_slot = if graph_renderer.starts_with("WORLDLINE-") {
            "WORLDLINE-R"
        } else {
            graph_renderer
        };
        graph_slot != slot
    }) {
        return;
    }
    let pitch_outputs = graph
        .nodes
        .iter()
        .filter(|node| node.node_type == "pitch_output")
        .collect::<Vec<_>>();
    if pitch_outputs.len() > 1 {
        return;
    }
    let ids = graph
        .nodes
        .iter()
        .map(|node| node.id)
        .collect::<HashSet<_>>();
    if ids.len() != graph.nodes.len() {
        return;
    }
    let node_ports =
        |node_type: &str| -> Option<(&'static [&'static str], &'static [&'static str])> {
            Some(match node_type {
                "constant" | "curve_input" | "phoneme_input" | "pitch_input" | "lfo" | "time"
                | "random_range" | "note_position" | "note_envelope" => {
                    let ports = if node_type == "random_range" {
                        &["min", "max"][..]
                    } else {
                        &[][..]
                    };
                    (ports, &["out"][..])
                }
                "phrase_notes" => (&[][..], &["index", "count"][..]),
                "curve_output" | "phoneme_output" | "pitch_output" => (&["value"][..], &[][..]),
                "masked_curve_input" => (&["fallback"][..], &["value", "mask"][..]),
                "add" | "subtract" | "multiply" | "divide" | "min" | "max" | "and" | "or"
                | "compare" => (&["a", "b"][..], &["out"][..]),
                "mix" => (&["a", "b", "factor"][..], &["out"][..]),
                "if_else" => (&["condition", "then", "else"][..], &["out"][..]),
                "smooth" | "abs" | "map_range" | "clamp" | "not" => (&["value"][..], &["out"][..]),
                "slew" => (&["value", "speed"][..], &["out"][..]),
                _ => return None,
            })
        };
    for node in &graph.nodes {
        let Some((_, _)) = node_ports(&node.node_type) else {
            return;
        };
        let needs_abbr = matches!(
            node.node_type.as_str(),
            "curve_input"
                | "masked_curve_input"
                | "curve_output"
                | "phoneme_input"
                | "phoneme_output"
        );
        if needs_abbr && node.parameters.get("abbr").is_none_or(String::is_empty) {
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
    }
    let mut incoming: HashMap<(i32, String), (i32, Option<String>)> = HashMap::new();
    for link in &graph.links {
        let (Some(to_port), Some(_)) = (link.to_port.as_ref(), ids.get(&link.from)) else {
            return;
        };
        let Some(from_node) = graph.nodes.iter().find(|node| node.id == link.from) else {
            return;
        };
        let Some((_, from_ports)) = node_ports(&from_node.node_type) else {
            return;
        };
        let from_port = link.from_port.as_deref().unwrap_or("out");
        let Some(to_node) = graph.nodes.iter().find(|node| node.id == link.to) else {
            return;
        };
        let Some((to_ports, _)) = node_ports(&to_node.node_type) else {
            return;
        };
        if !from_ports.contains(&from_port) || !to_ports.contains(&to_port.as_str()) {
            return;
        }
        if !ids.contains(&link.to)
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
    fn has_cycle(
        id: i32,
        incoming: &HashMap<(i32, String), (i32, Option<String>)>,
        states: &mut HashMap<i32, u8>,
    ) -> bool {
        match states.get(&id).copied() {
            Some(1) => return true,
            Some(2) => return false,
            _ => {}
        }
        states.insert(id, 1);
        for source in incoming
            .iter()
            .filter_map(|((target, _), (source, _))| (*target == id).then_some(*source))
        {
            if has_cycle(source, incoming, states) {
                return true;
            }
        }
        states.insert(id, 2);
        false
    }
    let mut validation_states = HashMap::new();
    if ids
        .iter()
        .any(|id| has_cycle(*id, &incoming, &mut validation_states))
    {
        return;
    }
    let node_by_id = graph
        .nodes
        .iter()
        .map(|node| (node.id, node))
        .collect::<HashMap<_, _>>();
    let pitch_output = pitch_outputs.first().copied().filter(|output| {
        incoming
            .keys()
            .any(|(target, port)| *target == output.id && port == "value")
    });
    let mut curve_output_ids = HashMap::<String, i32>::new();
    let mut curve_output_nodes = Vec::new();
    for node in graph
        .nodes
        .iter()
        .filter(|node| node.node_type == "curve_output")
    {
        let Some(abbr) = node.parameters.get("abbr") else {
            return;
        };
        if curve_output_ids.insert(abbr.clone(), node.id).is_some() {
            return;
        }
        if incoming
            .keys()
            .any(|(target, port)| *target == node.id && port == "value")
        {
            curve_output_nodes.push((abbr.clone(), node.id));
        }
    }
    if pitch_output.is_none() && curve_output_nodes.is_empty() {
        return;
    }
    let mut state = HashMap::<i32, u8>::new();
    let mut order = Vec::new();
    fn visit(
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
        let mut sources = incoming
            .iter()
            .filter_map(|((target, _), (source, _))| (*target == id).then_some(*source))
            .collect::<Vec<_>>();
        sources.sort_unstable();
        for source in sources {
            if !visit(source, incoming, state, order) {
                return false;
            }
        }
        state.insert(id, 2);
        order.push(id);
        true
    }
    if let Some(output) = pitch_output {
        if !visit(output.id, &incoming, &mut state, &mut order) {
            return;
        }
    }
    for (_, output_id) in &curve_output_nodes {
        if !visit(*output_id, &incoming, &mut state, &mut order) {
            return;
        }
    }
    let ticks = (0..curve.values.len())
        .map(|index| {
            curve
                .start_tick
                .saturating_sub(part.position)
                .saturating_add(index as i32 * 5)
        })
        .collect::<Vec<_>>();
    let mut values: HashMap<i32, Vec<Vec<f32>>> = HashMap::new();
    for id in order {
        let Some(node) = node_by_id.get(&id).copied() else {
            return;
        };
        let param = |name: &str, fallback: f32| {
            node.parameters
                .get(name)
                .and_then(|value| value.parse::<f32>().ok())
                .filter(|value| value.is_finite())
                .unwrap_or(fallback)
        };
        let input = |port: &str, fallback: f32, values: &HashMap<i32, Vec<Vec<f32>>>| {
            incoming
                .get(&(id, port.to_owned()))
                .and_then(|(source, source_port)| {
                    let source_node = node_by_id.get(source)?;
                    let source_index = match source_node.node_type.as_str() {
                        "masked_curve_input" => match source_port.as_deref() {
                            Some("mask") => 1,
                            _ => 0,
                        },
                        "phrase_notes" => match source_port.as_deref() {
                            Some("count") => 1,
                            _ => 0,
                        },
                        _ => 0,
                    };
                    values.get(source)?.get(source_index).cloned()
                })
                .unwrap_or_else(|| vec![param(port, fallback); ticks.len()])
        };
        let mut secondary_output = None;
        let sampled = match node.node_type.as_str() {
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
                    .find(|descriptor| descriptor.abbr == abbr)
                    .or_else(|| project.expression_descriptors.get(abbr))
                    .map_or(0., |descriptor| descriptor.default_value);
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
                let mut values = Vec::with_capacity(ticks.len());
                let mut mask = Vec::with_capacity(ticks.len());
                for (index, tick) in ticks.iter().enumerate() {
                    if let Some(value) = part.masked_curve(abbr, *tick) {
                        values.push(value);
                        mask.push(1.);
                    } else {
                        values.push(fallback[index]);
                        mask.push(0.);
                    }
                }
                secondary_output = Some(mask);
                values
            }
            "phoneme_input" => {
                let abbr = node
                    .parameters
                    .get("abbr")
                    .map(String::as_str)
                    .unwrap_or("");
                let descriptor = track
                    .expression_descriptors
                    .iter()
                    .find(|descriptor| descriptor.abbr == abbr)
                    .or_else(|| project.expression_descriptors.get(abbr));
                if let Some(descriptor) = descriptor.filter(|descriptor| descriptor.type_code == 0)
                {
                    let anchors = groups
                        .iter()
                        .zip(timings)
                        .filter_map(|(group, timing)| {
                            let note = notes.get(group.notes.start)?;
                            let value = group
                                .expression(note, abbr)
                                .unwrap_or(descriptor.default_value);
                            Some((timing.start_tick, value))
                        })
                        .collect::<Vec<_>>();
                    let mode = node
                        .parameters
                        .get("interpolation")
                        .map(String::as_str)
                        .unwrap_or("step");
                    ticks
                        .iter()
                        .map(|tick| sample_phoneme_expression(&anchors, *tick, mode))
                        .collect()
                } else {
                    vec![0.; ticks.len()]
                }
            }
            "pitch_input" => {
                let source = node
                    .parameters
                    .get("source")
                    .map(String::as_str)
                    .unwrap_or("pitch_bend");
                match source {
                    "notes" => curve.notes.clone(),
                    "vibrato" => curve.vibrato.clone(),
                    "mod_plus" => curve
                        .values
                        .iter()
                        .zip(&curve.parametric)
                        .zip(&ticks)
                        .map(|((value, base), tick)| value - base - part.curve("pitd", *tick))
                        .collect(),
                    _ => curve
                        .parametric
                        .iter()
                        .zip(&curve.vibrato)
                        .map(|(pitch, vibrato)| pitch - vibrato)
                        .collect(),
                }
            }
            "time" => {
                let beats = node
                    .parameters
                    .get("unit")
                    .is_some_and(|unit| unit == "beat");
                ticks
                    .iter()
                    .map(|tick| {
                        let absolute = part.position.saturating_add(*tick);
                        if beats {
                            absolute as f32 / crate::model::TICKS_PER_QUARTER as f32
                        } else {
                            (axis.ms(absolute as f64) / 1000.) as f32
                        }
                    })
                    .collect()
            }
            "phrase_notes" => {
                let mut indices = Vec::with_capacity(ticks.len());
                let mut counts = Vec::with_capacity(ticks.len());
                for tick in &ticks {
                    let note_index = notes[phrase_notes.clone()]
                        .iter()
                        .position(|note| note.position <= *tick && *tick < note.end());
                    if let Some(index) = note_index {
                        indices.push(index as f32);
                        counts.push(phrase_notes.len() as f32);
                    } else {
                        indices.push(-1.);
                        counts.push(0.);
                    }
                }
                secondary_output = Some(counts);
                indices
            }
            "lfo" => {
                let rate = param("rate", 5.).max(0.);
                let phase = param("phase", 0.);
                let amplitude = param("amplitude", 1.);
                let offset = param("offset", 0.);
                let beats = node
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
                        let cycles = if beats {
                            absolute as f64 / crate::model::TICKS_PER_QUARTER as f64 * rate as f64
                        } else {
                            axis.ms(absolute as f64) / 1000. * rate as f64
                        };
                        let p = (cycles + phase as f64).rem_euclid(1.);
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
                            _ => (std::f64::consts::TAU * (cycles + phase as f64)).sin(),
                        };
                        offset + amplitude * wave as f32
                    })
                    .collect()
            }
            "random_range" => {
                let rate = (param("rate", 5.) as f64).max(0.);
                let seed = node
                    .parameters
                    .get("seed")
                    .and_then(|value| value.parse::<i32>().ok())
                    .unwrap_or(0);
                let beats = node
                    .parameters
                    .get("unit")
                    .is_some_and(|unit| unit == "beat");
                let minimum = input("min", 0., &values);
                let maximum = input("max", 1., &values);
                ticks
                    .iter()
                    .zip(minimum)
                    .zip(maximum)
                    .map(|((tick, minimum), maximum)| {
                        let time = if beats {
                            part.position.saturating_add(*tick) as f64
                                / crate::model::TICKS_PER_QUARTER as f64
                        } else {
                            axis.ms(part.position.saturating_add(*tick) as f64) / 1000.
                        };
                        let bucket = time.mul_add(rate, 0.).floor() as i64 as u64;
                        let mut random = bucket
                            .wrapping_add((seed as u32 as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));
                        random = random.wrapping_add(0x9E37_79B9_7F4A_7C15);
                        random = (random ^ (random >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
                        random = (random ^ (random >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
                        random ^= random >> 31;
                        let unit = (random >> 11) as f64 / 9_007_199_254_740_992.;
                        let low = minimum.min(maximum);
                        let high = minimum.max(maximum);
                        (low as f64 + (high - low) as f64 * unit) as f32
                    })
                    .collect()
            }
            "add" | "subtract" | "multiply" | "divide" | "min" | "max" | "and" | "or" => {
                let a = input(
                    "a",
                    if node.node_type == "multiply" { 1. } else { 0. },
                    &values,
                );
                let b = input(
                    "b",
                    if node.node_type == "multiply" || node.node_type == "divide" {
                        1.
                    } else {
                        0.
                    },
                    &values,
                );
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
                        _ => a + b,
                    })
                    .collect()
            }
            "mix" => {
                let a = input("a", 0., &values);
                let b = input("b", 0., &values);
                let factor = input("factor", 0.5, &values);
                a.iter()
                    .zip(b)
                    .zip(factor)
                    .map(|((a, b), factor)| a + (b - a) * factor.clamp(0., 1.))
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
            "compare" => {
                let a = input("a", 0., &values);
                let b = input("b", 0., &values);
                let operator = node
                    .parameters
                    .get("operator")
                    .map(String::as_str)
                    .unwrap_or("less");
                a.iter()
                    .zip(b)
                    .map(|(a, b)| {
                        let result = match operator {
                            "less_equal" => *a <= b,
                            "greater" => *a > b,
                            "greater_equal" => *a >= b,
                            "equal" => *a == b,
                            "not_equal" => *a != b,
                            _ => *a < b,
                        };
                        if result { 1. } else { 0. }
                    })
                    .collect()
            }
            "if_else" => {
                let condition = input("condition", 0., &values);
                let then_value = input("then", 1., &values);
                let else_value = input("else", 0., &values);
                condition
                    .iter()
                    .zip(then_value)
                    .zip(else_value)
                    .map(|((condition, then_value), else_value)| {
                        if *condition != 0. {
                            then_value
                        } else {
                            else_value
                        }
                    })
                    .collect()
            }
            "smooth" => {
                let mut result = input("value", 0., &values);
                let attack_ms = param("attack_ms", 20.) as f64;
                let release_ms = param("release_ms", 20.) as f64;
                for index in 1..result.len() {
                    let current_tick = part.position.saturating_add(ticks[index]);
                    let previous_tick = part.position.saturating_add(ticks[index - 1]);
                    let dt = (axis.ms(current_tick as f64) - axis.ms(previous_tick as f64)).max(0.);
                    let tau = if result[index] > result[index - 1] {
                        attack_ms
                    } else {
                        release_ms
                    };
                    let amount = if tau > 0. { 1. - (-dt / tau).exp() } else { 1. };
                    result[index] = (result[index - 1] as f64
                        + (result[index] as f64 - result[index - 1] as f64) * amount)
                        as f32;
                }
                result
            }
            "slew" => {
                let target = input("value", 0., &values);
                let speed = input("speed", 100., &values);
                let cubic = node
                    .parameters
                    .get("easing")
                    .is_some_and(|easing| easing == "cubic");
                let mut result = vec![0.; target.len()];
                if !result.is_empty() {
                    let mut start = target[0] as f64;
                    let mut current_target = target[0] as f64;
                    let mut progress: f64 = 1.;
                    let mut velocity: f64 = 0.;
                    let mut tangent: f64 = 0.;
                    result[0] = target[0];
                    for index in 1..result.len() {
                        let speed = (speed[index] as f64).max(0.);
                        if target[index] as f64 != current_target {
                            start = result[index - 1] as f64;
                            current_target = target[index] as f64;
                            progress = 0.;
                            tangent = if speed > 0. {
                                (velocity * (current_target - start).signum() * 1.5 / speed)
                                    .clamp(0., 1.5)
                            } else {
                                0.
                            };
                        }
                        let current_tick = part.position.saturating_add(ticks[index]);
                        let previous_tick = part.position.saturating_add(ticks[index - 1]);
                        let dt = (axis.ms(current_tick as f64) - axis.ms(previous_tick as f64))
                            .max(0.)
                            / 1000.;
                        let distance = (current_target - start).abs();
                        progress = if distance == 0. {
                            1.
                        } else {
                            (progress + dt * speed / (distance * if cubic { 1.5 } else { 1. }))
                                .min(1.)
                        };
                        let amount = if cubic {
                            progress * progress * (3. - 2. * progress)
                                + tangent * progress * (1. - progress) * (1. - progress)
                        } else {
                            progress
                        };
                        result[index] = (start + (current_target - start) * amount) as f32;
                        let slope = if cubic {
                            6. * progress * (1. - progress)
                                + tangent * (1. - 4. * progress + 3. * progress * progress)
                        } else {
                            1.
                        };
                        velocity = if progress >= 1. {
                            0.
                        } else {
                            (current_target - start).signum() * speed * slope
                                / if cubic { 1.5 } else { 1. }
                        };
                    }
                }
                result
            }
            "note_position" => ticks
                .iter()
                .map(|tick| {
                    let position = *tick;
                    notes
                        .iter()
                        .find(|note| note.position <= position && position < note.end())
                        .map_or(0., |note| {
                            (position - note.position) as f32 / note.duration.max(1) as f32
                        })
                })
                .collect(),
            "note_envelope" => {
                let attack_ms = param("attack_ms", 0.) as f64;
                let release_ms = param("release_ms", 0.) as f64;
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
                        if attack_ms > 0. {
                            value = value.min((now - start) / attack_ms);
                        }
                        if release_ms > 0. {
                            value = value.min((end - now) / release_ms);
                        }
                        value.clamp(0., 1.) as f32
                    })
                    .collect()
            }
            "map_range" => {
                let min = param("in_min", 0.);
                let max = param("in_max", 1.);
                let out_min = param("out_min", 0.);
                let out_max = param("out_max", 1.);
                let clamp = node
                    .parameters
                    .get("clamp")
                    .is_some_and(|value| value == "true" || value == "1");
                input("value", 0., &values)
                    .into_iter()
                    .map(|value| {
                        let mut mapped = if max == min {
                            out_min
                        } else {
                            out_min + (value - min) * (out_max - out_min) / (max - min)
                        };
                        if clamp {
                            mapped = mapped.clamp(out_min.min(out_max), out_min.max(out_max));
                        }
                        mapped
                    })
                    .collect()
            }
            "clamp" => {
                let min = param("min", f32::NEG_INFINITY);
                let max = param("max", f32::INFINITY);
                input("value", 0., &values)
                    .into_iter()
                    .map(|value| min.max(max.min(value)))
                    .collect()
            }
            "pitch_output" => input("value", 0., &values),
            "curve_output" => input("value", 0., &values),
            _ => return,
        };
        let mut outputs = vec![sampled];
        if let Some(secondary) = secondary_output {
            outputs.push(secondary);
        }
        values.insert(id, outputs);
    }
    if let Some(output) = pitch_output
        && let Some(result) = values.get(&output.id).and_then(|output| output.first())
        && result.len() == curve.values.len()
        && result.iter().all(|value| value.is_finite())
    {
        curve.values.clone_from(result);
    }
    for (abbr, output_id) in curve_output_nodes {
        let Some(descriptor) = track
            .expression_descriptors
            .iter()
            .find(|descriptor| descriptor.abbr == abbr)
            .or_else(|| project.expression_descriptors.get(&abbr))
        else {
            continue;
        };
        if descriptor.type_code != 2 || abbr == "pitd" || !worldline_supports_curve(&abbr) {
            continue;
        }
        let Some(result) = values.get(&output_id).and_then(|output| output.first()) else {
            continue;
        };
        if result.len() != curve.values.len() || result.iter().any(|value| !value.is_finite()) {
            continue;
        }
        let mut driven = result
            .iter()
            .map(|value| value.clamp(descriptor.min, descriptor.max))
            .collect::<Vec<_>>();
        if abbr == "dyn" {
            for value in &mut driven {
                *value = if *value <= descriptor.min {
                    0.
                } else {
                    10f32.powf(*value / 200.)
                };
            }
        }
        curve.driven_curves.insert(abbr, driven);
    }
}
