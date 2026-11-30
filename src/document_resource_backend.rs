//! On-demand resource metadata and reviewed create commands. No ordinary-query IO.
use super::*;
use crate::document_resource::{self as resource, Create, Created, Details, Tab};
impl Session {
    pub fn resource_details(
        &mut self,
        name: String,
        tab: Tab,
        cancel: &AtomicBool,
    ) -> Result<Details> {
        let engine = match self {
            Self::Elasticsearch(_) => Engine::Elasticsearch,
            Self::MongoDb(_) => Engine::MongoDb,
        };
        resource::name(engine, &name, false).map_err(Error::message)?;
        check(cancel)?;
        match self {
            Self::Elasticsearch(elastic) => elastic.resource_details(name, tab, cancel),
            Self::MongoDb(mongo) => mongo.resource_details(name, tab, cancel),
        }
    }
    pub fn resource_create(&mut self, request: Create, cancel: &AtomicBool) -> Created {
        if !request.confirmed {
            return Created::Rejected(
                "Creation requires explicit Apply with Safe mode off.".into(),
            );
        }
        let engine = match self {
            Self::Elasticsearch(_) => Engine::Elasticsearch,
            Self::MongoDb(_) => Engine::MongoDb,
        };
        if let Err(error) = request.validate(engine) {
            return Created::Rejected(error);
        }
        if cancel.load(Ordering::Relaxed) {
            return Created::Rejected("Cancelled before dispatch; no creation sent.".into());
        }
        match self {
            Self::Elasticsearch(elastic) => elastic.resource_create(request, cancel),
            Self::MongoDb(mongo) => mongo.resource_create(request, cancel),
        }
    }
}
fn prepared(name: String, tab: Tab, raw: String, missing: bool, partial: bool) -> Result<Details> {
    if raw.len() > resource::MAX_METADATA {
        return Err(Error::message(
            "Metadata exceeds 2 MiB. Select a more specific resource.",
        ));
    }
    let json = crate::redis_value::pretty_json(raw.as_bytes())
        .unwrap_or(raw)
        .into();
    Ok(Details {
        name,
        tab,
        json,
        missing,
        partial,
        mongo_uuid: None,
        mongo_time_series: false,
        index_reason: None,
    })
}
impl Elastic {
    fn resource_request(
        &self,
        method: reqwest::Method,
        name: &str,
    ) -> Result<reqwest::RequestBuilder> {
        let mut url = self.endpoint.clone();
        url.path_segments_mut()
            .map_err(|_| Error::message("Invalid endpoint"))?
            .pop_if_empty()
            .push(name);
        let request = self.client.client.request(method, url);
        Ok(match self.settings.authentication {
            Authentication::None => request,
            Authentication::Password => {
                request.basic_auth(&self.settings.username, Some(&self.credentials.secret))
            }
            Authentication::ApiKey => {
                let mut header = reqwest::header::HeaderValue::from_str(&format!(
                    "ApiKey {}",
                    self.credentials.secret
                ))
                .map_err(|_| Error::message("Invalid API key header"))?;
                header.set_sensitive(true);
                request.header("Authorization", header)
            }
        })
    }
    fn resource_details(&self, name: String, tab: Tab, cancel: &AtomicBool) -> Result<Details> {
        let request = self.resource_request(reqwest::Method::GET, &name)?.query(&[
            ("expand_wildcards", "none"),
            ("include_defaults", "false"),
            ("master_timeout", "25s"),
        ]);
        let response=self.client.send(request,cancel,TIMEOUT,Duration::ZERO,resource::MAX_METADATA).map_err(|error|match error{crate::backend_http::Error::Cancelled=>Error::cancelled(),crate::backend_http::Error::TooLarge=>Error::message("Index metadata exceeds 2 MiB; choose a concrete index rather than a broad alias or data stream."),_=>Error::message("Index metadata request failed. Check the connection and metadata privileges.")})?;
        if response.status.as_u16() == 404 {
            return prepared(name, tab, "{}".into(), true, false);
        }
        if !response.status.is_success() {
            return Err(Error::message(format!(
                "Index metadata rejected (HTTP {}). Check view_index_metadata privileges.",
                response.status.as_u16()
            )));
        }
        let raw = String::from_utf8(response.bytes)
            .map_err(|_| Error::message("Metadata response is not UTF-8"))?;
        let _: &serde_json::value::RawValue = serde_json::from_str(&raw)
            .map_err(|_| Error::message("Invalid index metadata JSON"))?;
        prepared(name, tab, raw, false, false)
    }
    fn resource_create(&self, request: Create, cancel: &AtomicBool) -> Created {
        let http = match self.resource_request(reqwest::Method::PUT, &request.name) {
            Ok(http) => http,
            Err(error) => return Created::Rejected(error.message),
        };
        let http = http
            .query(&[("master_timeout", "25s"), ("timeout", "25s")])
            .header("Content-Type", "application/json")
            .body(request.options.to_string());
        let response = match self.client.send(
            http,
            cancel,
            TIMEOUT,
            Duration::ZERO,
            resource::MAX_METADATA,
        ) {
            Ok(response) => response,
            Err(_) => return Created::unknown(),
        };
        if !response.status.is_success() {
            return if matches!(response.status.as_u16(), 400 | 401 | 403 | 409 | 413 | 429) {
                Created::Rejected(format!(
                    "Index creation rejected (HTTP {}). Check duplicate names, options and create_index privileges.",
                    response.status.as_u16()
                ))
            } else {
                Created::unknown()
            };
        }
        let value: Value = match serde_json::from_slice(&response.bytes) {
            Ok(value) => value,
            Err(_) => return Created::unknown(),
        };
        if value["acknowledged"] != true || value["index"].as_str() != Some(&request.name) {
            return Created::unknown();
        }
        Created::Applied(request.name)
    }
}
impl Mongo {
    fn resource_details(&self, name: String, tab: Tab, cancel: &AtomicBool) -> Result<Details> {
        let database = self.database.clone();
        self.run(cancel,move|stop|async move {
            check(&stop)?;
            let command=match tab{
                Tab::Definition=>mongodb::bson::doc!{"listCollections":1,"filter":{"name":&name},"cursor":{"batchSize":2},"maxTimeMS":25000},
                Tab::Indexes=>mongodb::bson::doc!{"listIndexes":&name,"cursor":{"batchSize":128},"maxTimeMS":25000},
            };
            let mut response=match database.run_command(command).selection_criteria(mongodb::options::SelectionCriteria::ReadPreference(mongodb::options::ReadPreference::Primary)).await {
                Ok(response)=>response,
                Err(error) if matches!(error.kind.as_ref(),mongodb::error::ErrorKind::Command(command) if command.code==26)=>return prepared(name,tab,"[]".into(),true,false),
                Err(error)=>return Err(mongo_error(error)),
            };
            let Some(mongodb::bson::Bson::Document(mut cursor))=response.remove("cursor")else{return Err(Error::message("Metadata response has no cursor"));};
            let cursor_id=cursor.get_i64("id").map_err(|_|Error::message("Invalid metadata cursor ID"))?;
            // Normal filtered options and <=64-index catalogs finish in one batch.
            // If a bounded metadata batch leaves a cursor, clean up only that cursor.
            if cursor_id!=0 {
                let prefix=format!("{}.",database.name());
                let collection=cursor.get_str("ns").ok().and_then(|ns|ns.strip_prefix(&prefix)).ok_or_else(||Error::message("Invalid metadata cursor namespace"))?;
                database.run_command(mongodb::bson::doc!{"killCursors":collection,"cursors":[cursor_id]}).selection_criteria(mongodb::options::SelectionCriteria::ReadPreference(mongodb::options::ReadPreference::Primary)).await.map_err(mongo_error)?;
            }
            check(&stop)?;
            let Some(mongodb::bson::Bson::Array(batch))=cursor.remove("firstBatch")else{return Err(Error::message("Metadata response has no first batch"));};
            let missing=batch.is_empty();let mut partial=cursor_id!=0;let mut items=Vec::new();let mut bytes=2usize;
            let mut uuid=None;let mut reason=None;let mut time_series=false;
            if tab==Tab::Definition && let Some(mongodb::bson::Bson::Document(info))=batch.first() {
                let ordinary=info.get_str("type")==Ok("collection") && info.get_document("options").is_ok_and(|options|!options.contains_key("timeseries"));
                time_series=info.get_str("type")==Ok("timeseries") && !name.starts_with("system.buckets.");
                if ordinary || time_series {
                    uuid=info.get_document("info").ok().and_then(|info|info.get("uuid")).and_then(|value|if let mongodb::bson::Bson::Binary(binary)=value {Some(binary.clone())}else{None}).filter(|binary|binary.subtype==mongodb::bson::spec::BinarySubtype::Uuid && binary.bytes.len()==16);
                    if uuid.is_none() && !time_series {reason=Some("This server did not return a valid collection UUID. Reload Options before index creation.".into());}
                } else {reason=Some("Views and physical time-series bucket collections cannot be targeted by this index editor.".into());}
            }
            for item in batch {
                if items.len()>=128{partial=true;break;}
                let encoded=mongodb::bson::to_vec(&mongodb::bson::doc!{"item":&item}).map_err(|_|Error::message("Invalid metadata BSON"))?;
                if bytes.saturating_add(encoded.len())>resource::MAX_METADATA{partial=true;break;}
                let value=item.into_canonical_extjson();let raw=value.to_string();
                if bytes.saturating_add(raw.len()+1)>resource::MAX_METADATA{partial=true;break;}
                bytes+=raw.len()+1;items.push(raw);
            }
            let mut details=prepared(name,tab,format!("[{}]",items.join(",")),missing,partial)?;
            details.mongo_uuid=uuid;details.mongo_time_series=time_series;details.index_reason=reason;Ok(details)
        })
    }
    fn resource_create(&self, request: Create, cancel: &AtomicBool) -> Created {
        if self
            .database
            .write_concern()
            .is_some_and(|concern| concern.w == Some(mongodb::options::Acknowledgment::Nodes(0)))
        {
            return Created::Rejected(
                "Creation requires acknowledged writes; remove w=0 from the URI.".into(),
            );
        }
        if self.database.name().len() + request.name.len() + 1 > 255 {
            return Created::Rejected(
                "Database and collection namespace exceeds 255 bytes.".into(),
            );
        }
        let options = match mutation::mongo_document(&request.options) {
            Ok(options) => options,
            Err(error) => return Created::Rejected(error),
        };
        let mut command = mongodb::bson::doc! {"create":&request.name};
        command.extend(options);
        command.insert("maxTimeMS", 25000);
        if let Some(concern) = self.database.write_concern() {
            match mongodb::bson::to_document(concern) {
                Ok(concern) => {
                    command.insert("writeConcern", concern);
                }
                Err(_) => {
                    return Created::Rejected("Could not encode configured write concern.".into());
                }
            }
        }
        let database = self.database.clone();
        let dispatched = Arc::new(AtomicBool::new(false));
        let sent = dispatched.clone();
        let result=self.run(cancel,move|stop|async move{
            if stop.load(Ordering::Relaxed){return Ok(Created::Rejected("Cancelled before dispatch.".into()));}
            sent.store(true,Ordering::Relaxed);
            Ok(match database.run_command(command).selection_criteria(mongodb::options::SelectionCriteria::ReadPreference(mongodb::options::ReadPreference::Primary)).await {
                Ok(response) if !response.contains_key("writeConcernError")=>Created::Applied(request.name),
                Ok(_)=>Created::unknown(),
                Err(error)=>match error.kind.as_ref(){mongodb::error::ErrorKind::Command(command) if matches!(command.code,2|9|13|18|48|72|73)=>Created::Rejected(format!("Collection creation rejected (MongoDB code {}). Check the name, options and createCollection privileges.",command.code)),_=>Created::unknown()}
            })
        });
        match result {
            Ok(result) => result,
            Err(error) if !dispatched.load(Ordering::Relaxed) => Created::Rejected(error.message),
            Err(_) => Created::unknown(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    fn fixture(
        responses: Vec<Option<String>>,
    ) -> (
        Session,
        std::sync::mpsc::Receiver<String>,
        std::thread::JoinHandle<()>,
    ) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (sender, received) = std::sync::mpsc::channel();
        let task = std::thread::spawn(move || {
            for response in responses {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut bytes = Vec::new();
                let mut byte = [0u8; 1];
                while !bytes.ends_with(b"\r\n\r\n") {
                    socket.read_exact(&mut byte).unwrap();
                    bytes.push(byte[0]);
                }
                let header = String::from_utf8(bytes.clone()).unwrap();
                let length = header
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .map(|n| n.trim().parse::<usize>().unwrap())
                    })
                    .unwrap_or(0);
                let mut body = vec![0; length];
                socket.read_exact(&mut body).unwrap();
                bytes.extend(body);
                sender.send(String::from_utf8(bytes).unwrap()).unwrap();
                if let Some(body) = response {
                    write!(
                        socket,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                    .unwrap();
                }
            }
        });
        let session = Session::connect(
            Settings {
                endpoint: format!("http://{address}"),
                ..Default::default()
            },
            Credentials {
                secret: String::new(),
            },
        )
        .unwrap();
        (session, received, task)
    }
    #[test]
    fn create_is_single_exact_command_and_metadata_keeps_numeric_lexemes() {
        let raw = r#"{"events":{"settings":{"custom":123456789012345678901234567890.123456789},"mappings":{}}}"#;
        let (mut session, requests, task) = fixture(vec![
            Some(r#"{"acknowledged":true,"index":"events"}"#.into()),
            Some(raw.into()),
        ]);
        let options = r#"{"mappings":{"_meta":{"amount":0.12345678901234567890123456789}}}"#;
        let request = Create {
            name: "events".into(),
            options: options.into(),
            confirmed: true,
        };
        assert!(matches!(
            session.resource_create(request, &AtomicBool::new(false)),
            Created::Applied(_)
        ));
        let details = session
            .resource_details("events".into(), Tab::Definition, &AtomicBool::new(false))
            .unwrap();
        assert!(
            details
                .json
                .contains("123456789012345678901234567890.123456789")
        );
        task.join().unwrap();
        let commands: Vec<_> = requests.try_iter().collect();
        assert_eq!(commands.len(), 2);
        assert!(commands[0].starts_with("PUT /events?"));
        assert!(commands[0].ends_with(options));
        assert!(commands[1].starts_with("GET /events?"));
    }
    #[test]
    fn lost_create_ack_is_unknown_and_never_replayed() {
        let (mut session, requests, task) = fixture(vec![None]);
        let request = Create {
            name: "events".into(),
            options: "{}".into(),
            confirmed: true,
        };
        assert!(matches!(
            session.resource_create(request, &AtomicBool::new(false)),
            Created::Unknown(_)
        ));
        task.join().unwrap();
        assert_eq!(requests.try_iter().count(), 1);
    }
    #[test]
    #[ignore = "requires disposable Elasticsearch and RUSTABLE_ELASTIC_QA=1"]
    fn elastic_real_create_and_bounded_definition() {
        assert_eq!(std::env::var("RUSTABLE_ELASTIC_QA").as_deref(), Ok("1"));
        let mut session = Session::connect(
            Settings {
                endpoint: "http://127.0.0.1:49200".into(),
                username: "elastic".into(),
                authentication: Authentication::Password,
                ..Default::default()
            },
            Credentials {
                secret: "rustable-disposable-elastic-password".into(),
            },
        )
        .unwrap();
        let name = format!("rustable-managed-{}", chrono::Utc::now().timestamp_millis());
        let request=Create{name:name.clone(),options:r#"{"settings":{"number_of_shards":1,"number_of_replicas":0},"mappings":{"properties":{"amount":{"type":"scaled_float","scaling_factor":100}}}}"#.into(),confirmed:true};
        let cancel = AtomicBool::new(false);
        assert!(matches!(
            session.resource_create(request.clone(), &cancel),
            Created::Applied(_)
        ));
        assert!(matches!(
            session.resource_create(request, &cancel),
            Created::Rejected(_)
        ));
        let details = session
            .resource_details(name, Tab::Definition, &cancel)
            .unwrap();
        assert!(!details.missing);
        assert!(details.json.contains("scaled_float"));
        assert!(details.json.len() < resource::MAX_METADATA);
    }
    #[test]
    #[ignore = "requires disposable MongoDB and RUSTABLE_MONGO_QA=1"]
    fn mongo_real_create_validator_options_and_indexes() {
        assert_eq!(std::env::var("RUSTABLE_MONGO_QA").as_deref(), Ok("1"));
        let mut session = Session::connect(
            Settings {
                engine: Engine::MongoDb,
                endpoint: "mongodb://127.0.0.1:47017".into(),
                database: "rustable_document_fixture".into(),
                username: "rustable_fixture_admin".into(),
                authentication: Authentication::Password,
                ..Default::default()
            },
            Credentials {
                secret: "rustable-test-only-admin".into(),
            },
        )
        .unwrap();
        let name = format!("managed_{}", chrono::Utc::now().timestamp_millis());
        let request=Create{name:name.clone(),options:r#"{"validator":{"$jsonSchema":{"bsonType":"object","required":["amount"]}},"validationLevel":"strict"}"#.into(),confirmed:true};
        let cancel = AtomicBool::new(false);
        assert!(matches!(
            session.resource_create(request.clone(), &cancel),
            Created::Applied(_)
        ));
        // MongoDB create is a successful no-op for identical existing options.
        assert!(matches!(
            session.resource_create(request.clone(), &cancel),
            Created::Applied(_)
        ));
        let conflicting = Create {
            options: r#"{"validationLevel":"moderate"}"#.into(),
            ..request
        };
        assert!(matches!(
            session.resource_create(conflicting, &cancel),
            Created::Rejected(_)
        ));
        let details = session
            .resource_details(name.clone(), Tab::Definition, &cancel)
            .unwrap();
        assert!(details.json.contains("validator"));
        assert!(!details.missing);
        let indexes = session
            .resource_details(name, Tab::Indexes, &cancel)
            .unwrap();
        assert!(indexes.json.contains("_id_"));
        assert!(!indexes.partial);
    }
}
