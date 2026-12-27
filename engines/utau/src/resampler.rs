#[derive(Clone, Debug, PartialEq)]
pub struct ExpressionFlagInput {
    pub abbr: String,
    pub type_code: u8,
    pub default_value: f64,
    pub options: Vec<String>,
    pub flag: Option<String>,
    pub skip_output_if_default: bool,
    pub is_flag: bool,
    pub value: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResamplerFlag {
    pub name: String,
    pub value: Option<i32>,
}

/// Resolve UTAU resampler flags, with track descriptors overriding project
/// descriptors whose abbreviations match case-insensitively.
pub fn expression_flags(
    project: &[ExpressionFlagInput],
    track: &[ExpressionFlagInput],
) -> Vec<ResamplerFlag> {
    let mut flags = Vec::new();
    for descriptor in project.iter().filter(|descriptor| {
        !track
            .iter()
            .any(|track_descriptor| track_descriptor.abbr.eq_ignore_ascii_case(&descriptor.abbr))
    }) {
        append_flag(descriptor, &mut flags);
    }
    for descriptor in track {
        append_flag(descriptor, &mut flags);
    }
    flags
}

fn append_flag(descriptor: &ExpressionFlagInput, flags: &mut Vec<ResamplerFlag>) {
    let value = descriptor.value.unwrap_or(descriptor.default_value);
    if descriptor.type_code == 0 {
        let Some(name) = descriptor.flag.as_ref().filter(|flag| !flag.is_empty()) else {
            return;
        };
        let value = value.trunc() as i32;
        if descriptor.skip_output_if_default && value == descriptor.default_value.trunc() as i32 {
            return;
        }
        flags.push(ResamplerFlag {
            name: name.clone(),
            value: Some(value),
        });
    } else if descriptor.type_code == 1 && descriptor.is_flag {
        let Some(name) = descriptor.options.get(value.trunc().max(0.) as usize) else {
            return;
        };
        if !name.is_empty() {
            flags.push(ResamplerFlag {
                name: name.clone(),
                value: None,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numeric(
        abbr: &str,
        flag: &str,
        default_value: f64,
        value: Option<f64>,
    ) -> ExpressionFlagInput {
        ExpressionFlagInput {
            abbr: abbr.into(),
            type_code: 0,
            default_value,
            options: Vec::new(),
            flag: Some(flag.into()),
            skip_output_if_default: true,
            is_flag: false,
            value,
        }
    }

    #[test]
    fn track_descriptors_override_project_descriptors_case_insensitively() {
        let project = [numeric("velocity", "g", 100., Some(120.))];
        let track = [numeric("VELOCITY", "l", 80., Some(90.))];

        assert_eq!(
            expression_flags(&project, &track),
            vec![ResamplerFlag {
                name: "l".into(),
                value: Some(90),
            }]
        );
    }

    #[test]
    fn defaults_and_flag_options_follow_utau_output_rules() {
        let numeric_default = numeric("vel", "g", 100., None);
        let mut option = ExpressionFlagInput {
            abbr: "color".into(),
            type_code: 1,
            default_value: 0.,
            options: vec![String::new(), "C".into()],
            flag: None,
            skip_output_if_default: false,
            is_flag: true,
            value: Some(1.),
        };
        assert_eq!(
            expression_flags(&[numeric_default], &[option.clone()]),
            vec![ResamplerFlag {
                name: "C".into(),
                value: None,
            }]
        );
        option.value = Some(99.);
        assert!(expression_flags(&[], &[option]).is_empty());
    }
}
