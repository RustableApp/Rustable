//! Single reviewed createIndexes, guarded by the collection UUID loaded in Options.
use super::*;
use crate::{document_index::Create, document_resource::Created};
impl Session {
    pub fn index_create(&mut self, request: Create, cancel: &AtomicBool) -> Created {
        if !request.confirmed {
            return Created::Rejected(
                "Index creation requires explicit Apply with Safe mode off.".into(),
            );
        }
        if cancel.load(Ordering::Relaxed) {
            return Created::Rejected("Cancelled before dispatch; no index command sent.".into());
        }
        let spec = match request.spec() {
            Ok(spec) => spec,
            Err(error) => return Created::Rejected(error),
        };
        match self {
            Self::MongoDb(mongo) => mongo.index_create(request, spec, cancel),
            _ => Created::Rejected("This index builder is for MongoDB collections.".into()),
        }
    }
}
impl Mongo {
    fn index_create(
        &self,
        request: Create,
        spec: mongodb::bson::Document,
        cancel: &AtomicBool,
    ) -> Created {
        if self
            .database
            .write_concern()
            .is_some_and(|concern| concern.w == Some(mongodb::options::Acknowledgment::Nodes(0)))
        {
            return Created::Rejected(
                "Index creation requires acknowledged writes; remove w=0 from the URI.".into(),
            );
        }
        let mut command = request.command(spec);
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
                Err(error)=>match error.kind.as_ref(){
                    mongodb::error::ErrorKind::Command(command) if command.code==361=>Created::Rejected("Collection identity changed. Reload collection options and review a new index draft; this command did not target the replacement collection.".into()),
                    mongodb::error::ErrorKind::Command(command) if command.code==11000=>Created::Rejected("Unique index creation rejected because existing documents contain duplicate indexed values. Resolve duplicates or review a suitable partial filter before another build.".into()),
                    mongodb::error::ErrorKind::Command(command) if matches!(command.code,85|86)=>Created::Rejected("An existing index conflicts with this name or key pattern. Inspect the server definitions; no index was replaced.".into()),
                    mongodb::error::ErrorKind::Command(command) if matches!(command.code,13|18)=>Created::Rejected("Index creation was not authorized. Check authentication and createIndex privileges for this collection.".into()),
                    mongodb::error::ErrorKind::Command(command) if matches!(command.code,2|9|26|67|72)=>Created::Rejected(format!("Index creation rejected (MongoDB code {}). Check field types, index options and the selected collection.",command.code)),
                    _=>Created::unknown(),
                }
            })
        });
        match result {
            Ok(outcome) => outcome,
            Err(error) if !dispatched.load(Ordering::Relaxed) => Created::Rejected(error.message),
            Err(_) => Created::unknown(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document_index::{Key, KeyType};
    #[test]
    #[ignore = "requires disposable MongoDB and RUSTABLE_MONGO_QA=1"]
    fn mongo_real_time_series_explicit_name_binding_and_missing_namespace() {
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
        let name = format!("timeseries_{}", chrono::Utc::now().timestamp_millis());
        let cancel = AtomicBool::new(false);
        assert!(matches!(
            session.resource_create(
                crate::document_resource::Create {
                    name: name.clone(),
                    options: r#"{"timeseries":{"timeField":"timestamp","metaField":"tenant"}}"#
                        .into(),
                    confirmed: true,
                },
                &cancel
            ),
            Created::Applied(_)
        ));
        let metadata = session
            .resource_details(
                name.clone(),
                crate::document_resource::Tab::Definition,
                &cancel,
            )
            .unwrap();
        assert!(metadata.mongo_time_series);
        assert!(
            metadata.mongo_uuid.is_none(),
            "Mongo8 logical time-series has no UUID"
        );
        let mut request = Create::time_series(name.clone(), metadata.mongo_uuid);
        request.name = "tenant_explicit".into();
        request.keys[0].field = "tenant".into();
        request.confirmed = true;
        assert!(matches!(
            session.index_create(request.clone(), &cancel),
            Created::Rejected(_)
        ));
        request.identity = crate::document_index::Identity::TimeSeriesName { acknowledged: true };
        let outcome = session.index_create(request.clone(), &cancel);
        assert!(matches!(outcome, Created::Applied(_)), "{outcome:?}");
        let Session::MongoDb(mongo) = &session else {
            panic!()
        };
        mongo
            .runtime
            .block_on(async {
                mongo
                    .database
                    .run_command(mongodb::bson::doc! {"drop": &name})
                    .await
            })
            .unwrap();
        // Public createIndexes recreates a missing namespace as an ordinary collection.
        // This behavior is explicitly reviewed; no UUID draft is ever downgraded.
        let outcome = session.index_create(request, &cancel);
        assert!(matches!(outcome, Created::Applied(_)), "{outcome:?}");
        let current = session
            .resource_details(
                name.clone(),
                crate::document_resource::Tab::Definition,
                &cancel,
            )
            .unwrap();
        assert!(!current.mongo_time_series);
        assert!(current.mongo_uuid.is_some());
        let Session::MongoDb(mongo) = &session else {
            panic!()
        };
        mongo
            .runtime
            .block_on(async {
                mongo
                    .database
                    .run_command(mongodb::bson::doc! {"drop": &name})
                    .await
            })
            .unwrap();
    }
    #[test]
    #[ignore = "requires disposable MongoDB and RUSTABLE_MONGO_QA=1"]
    fn mongo_real_ordered_index_ttl_and_collection_identity_race() {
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
        let name = format!("indexed_{}", chrono::Utc::now().timestamp_millis());
        let cancel = AtomicBool::new(false);
        let collection = crate::document_resource::Create {
            name: name.clone(),
            options: "{}".into(),
            confirmed: true,
        };
        assert!(matches!(
            session.resource_create(collection.clone(), &cancel),
            Created::Applied(_)
        ));
        let metadata = session
            .resource_details(
                name.clone(),
                crate::document_resource::Tab::Definition,
                &cancel,
            )
            .unwrap();
        let original_uuid = metadata.mongo_uuid.unwrap();
        let mut request = Create::new(name.clone(), original_uuid.clone());
        request.name = "tenant_created".into();
        request.keys = vec![
            Key {
                field: "tenant".into(),
                kind: KeyType::Ascending,
            },
            Key {
                field: "created_at".into(),
                kind: KeyType::Descending,
            },
        ];
        assert!(matches!(
            session.index_create(request.clone(), &cancel),
            Created::Rejected(_)
        ));
        request.confirmed = true;
        assert!(matches!(
            session.index_create(request.clone(), &cancel),
            Created::Applied(_)
        ));
        let indexes = session
            .resource_details(
                name.clone(),
                crate::document_resource::Tab::Indexes,
                &cancel,
            )
            .unwrap();
        let indexes: Value = serde_json::from_str(&indexes.json).unwrap();
        let compound = indexes
            .as_array()
            .unwrap()
            .iter()
            .find(|index| index["name"] == "tenant_created")
            .unwrap();
        assert_eq!(
            compound["key"]
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["tenant", "created_at"]
        );
        let mut ttl = Create::new(name.clone(), original_uuid.clone());
        ttl.name = "expires".into();
        ttl.keys = vec![Key {
            field: "expires_at".into(),
            kind: KeyType::Ascending,
        }];
        ttl.ttl = Some(3600);
        ttl.confirmed = true;
        assert!(matches!(
            session.index_create(ttl.clone(), &cancel),
            Created::Rejected(_)
        ));
        ttl.ttl_acknowledged = true;
        assert!(matches!(
            session.index_create(ttl, &cancel),
            Created::Applied(_)
        ));
        let Session::MongoDb(mongo) = &session else {
            panic!("Mongo session")
        };
        let database = mongo.database.clone();
        let dropped = name.clone();
        mongo
            .run(&cancel, move |_| async move {
                database
                    .run_command(mongodb::bson::doc! {"drop":dropped})
                    .await
                    .map_err(mongo_error)
            })
            .unwrap();
        request.name = "stale_after_drop".into();
        assert!(matches!(
            session.index_create(request.clone(), &cancel),
            Created::Rejected(_)
        ));
        assert!(
            session
                .resource_details(
                    name.clone(),
                    crate::document_resource::Tab::Definition,
                    &cancel
                )
                .unwrap()
                .missing,
            "stale UUID must not implicitly recreate a collection"
        );
        assert!(matches!(
            session.resource_create(collection, &cancel),
            Created::Applied(_)
        ));
        let new_uuid = session
            .resource_details(
                name.clone(),
                crate::document_resource::Tab::Definition,
                &cancel,
            )
            .unwrap()
            .mongo_uuid
            .unwrap();
        assert_ne!(new_uuid, original_uuid);
        assert!(matches!(
            session.index_create(request, &cancel),
            Created::Rejected(_)
        ));
        let indexes = session
            .resource_details(name, crate::document_resource::Tab::Indexes, &cancel)
            .unwrap();
        assert!(!indexes.json.contains("stale_after_drop"));
    }
}
