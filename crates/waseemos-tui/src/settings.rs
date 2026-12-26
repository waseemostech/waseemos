use waseemos_config::WaseemosConfig;
#[derive(Clone)]
pub struct GatewayForm {
    pub fields: Vec<String>,
    pub focused: usize,
    pub editing: bool,
}
impl GatewayForm {
    pub fn from_config(config: &WaseemosConfig) -> Self {
        let mut fields = vec![
            config.agents.defaults.workspace.clone(),
            config.gateway.port.to_string(),
            config.gateway.bind.clone(),
            config
                .gateway
                .auth
                .mode
                .clone()
                .unwrap_or_else(|| "none".into()),
            String::new(),
        ];
        fields.extend(crate::agent_settings::fields(config));
        Self {
            fields,
            focused: 0,
            editing: false,
        }
    }
    pub fn apply(&self, mut config: WaseemosConfig) -> Result<WaseemosConfig, String> {
        if self.fields.len() != 5 + crate::agent_settings::LABELS.len() {
            return Err("Settings form is incomplete".into());
        }
        crate::agent_settings::apply(&self.fields[5..], &mut config)?;
        config.agents.defaults.workspace = self.fields[0].clone();
        config.gateway.port = self.fields[1]
            .parse()
            .map_err(|_| "Port must be 1..65535")?;
        config.gateway.bind = self.fields[2].clone();
        config.gateway.auth.mode = Some(self.fields[3].clone());
        if !self.fields[4].is_empty() {
            match self.fields[3].as_str() {
                "token" => config.gateway.auth.token = Some(self.fields[4].clone()),
                "password" => config.gateway.auth.password = Some(self.fields[4].clone()),
                _ => {}
            }
        }
        waseemos_config::validation::validate_config(&config).map_err(|errors| {
            errors
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("; ")
        })?;
        let auth = waseemos_gateway::auth::resolve_gateway_auth(
            config.gateway.auth.mode.clone(),
            config.gateway.auth.token.clone(),
            config.gateway.auth.password.clone(),
            Some(false),
            None,
        );
        waseemos_gateway::auth::assert_gateway_auth_configured(&auth).map_err(str::to_string)?;
        if !matches!(
            config.gateway.bind.as_str(),
            "loopback" | "localhost" | "127.0.0.1" | "::1"
        ) && auth.mode == waseemos_gateway::auth::ResolvedGatewayAuthMode::None
        {
            return Err("Network binding requires token/password authentication".into());
        }
        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_form_config_round_trips_under_strict_schema() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("waseemos.json");
        let mut form = GatewayForm::from_config(&WaseemosConfig::default());
        form.fields[0] = dir.path().join("workspace").to_string_lossy().into_owned();
        form.fields[1] = "19001".into();
        form.fields[3] = "token".into();
        form.fields[4] = "secret-token-value".into();
        let config = form.apply(WaseemosConfig::default()).unwrap();
        waseemos_config::io::save_config(&path, &config).unwrap();
        let loaded = waseemos_config::io::load_config(&path).unwrap();
        assert_eq!(loaded.gateway.port, 19001);
        assert_eq!(
            serde_json::to_value(&loaded).unwrap(),
            serde_json::to_value(&config).unwrap()
        );
    }
}
