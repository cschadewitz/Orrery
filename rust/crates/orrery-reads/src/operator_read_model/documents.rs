//! Request and work-item links discovered from public run headers, not whole document dumps.

use std::rc::Rc;

use indexmap::IndexSet;
use orrery_base::Result;
use orrery_model::{OrreryEventPayload, Request, WorkItem};
use orrery_protocol::generated::operator_reads::{OperatorCollection, OperatorPageParams, OperatorRow};
use orrery_store::{Document, DocumentStore, EventStore};

use super::events::first;
use super::{
    OpenCollection, OperatorCollections, OperatorSnapshot, RevisionOf, open_collection, read_rows, revision_digest,
};

/// What the request and item collections are read from.
#[derive(Clone)]
pub struct LinkedDocuments {
    pub events: Rc<dyn EventStore>,
    pub requests: Rc<dyn DocumentStore<Request>>,
    pub items: Rc<dyn DocumentStore<WorkItem>>,
}

/// A document that a run names in its header.
trait Linked: Document {
    const KIND: &'static str;
    fn updated_at(&self) -> &str;
    /// The status and the links.
    fn fill(self, row: &mut OperatorRow);
}

impl Linked for Request {
    const KIND: &'static str = "request";

    fn updated_at(&self) -> &str {
        &self.updated_at
    }

    fn fill(self, row: &mut OperatorRow) {
        row.status = Some(self.status.as_str().to_owned());
        row.run_id = self.program_run_id.filter(|run_id| !run_id.is_empty());
    }
}

impl Linked for WorkItem {
    const KIND: &'static str = "work-item";

    fn updated_at(&self) -> &str {
        &self.updated_at
    }

    fn fill(self, row: &mut OperatorRow) {
        row.status = Some(self.status.as_str().to_owned());
        row.run_id = self.run_id.filter(|run_id| !run_id.is_empty());
        row.request_id = Some(self.request_id);
    }
}

pub fn operator_linked_document_collections(sources: &LinkedDocuments) -> OperatorCollections {
    let requests = linked(sources.events.clone(), sources.requests.clone());
    let items = linked(sources.events.clone(), sources.items.clone());
    [
        (OperatorCollection::Requests, requests),
        (OperatorCollection::Items, items),
    ]
    .into_iter()
    .collect()
}

fn linked<T: Linked + 'static>(events: Rc<dyn EventStore>, documents: Rc<dyn DocumentStore<T>>) -> OpenCollection {
    open_collection(move |params, _| {
        let (events, documents) = (events.clone(), documents.clone());
        async move {
            let records = index(&*events, &*documents, &params).await?;
            let revision = revision_digest(RevisionOf::Document, &records);
            let rows = {
                let documents = documents.clone();
                read_rows(records.into_iter(), move |mut records| {
                    let documents = documents.clone();
                    async move {
                        let Some((id, _)) = records.next() else {
                            return Ok(None);
                        };
                        let document = documents.get(&id).await?;
                        Ok(Some((
                            Vec::from_iter(document.map(|document| row(id, document))),
                            records,
                        )))
                    }
                })
            };
            Ok(OperatorSnapshot::new(revision, rows, move || {
                let (events, documents, params) = (events.clone(), documents.clone(), params.clone());
                async move {
                    let records = index(&*events, &*documents, &params).await?;
                    Ok(revision_digest(RevisionOf::Document, &records))
                }
            }))
        }
    })
}

fn row<T: Linked>(id: String, document: T) -> OperatorRow {
    let mut row = OperatorRow::new(id, T::KIND.to_owned());
    row.at = Some(document.updated_at().to_owned());
    document.fill(&mut row);
    let left_out = ["body", "title", "paths", "unlinked-documents"];
    row.omitted = Some(left_out.map(str::to_owned).to_vec());
    row
}

/// The documents that runs link to, each with when it was last written.
async fn index<T: Linked>(
    events: &dyn EventStore,
    documents: &dyn DocumentStore<T>,
    params: &OperatorPageParams,
) -> Result<Vec<(String, String)>> {
    let of_requests = params.collection == OperatorCollection::Requests;
    let given = |id: &Option<String>| id.clone().filter(|id| !id.is_empty());
    let wanted = given(&params.request_id);
    let mut ids = IndexSet::new();
    if let (true, Some(id)) = (of_requests, &wanted) {
        ids.insert(id.clone());
    } else {
        let run_ids = match given(&params.run_id) {
            Some(run_id) => vec![run_id],
            None => events.list_runs().await?,
        };
        for run_id in run_ids {
            let Some(first) = first(events, &run_id).await? else {
                continue;
            };
            let OrreryEventPayload::RunCreated(created) = &first.payload else {
                continue;
            };
            if params.run_id.is_none() && created.eval_trial.is_some() {
                continue;
            }
            if wanted.is_some() && wanted != created.request_id {
                continue;
            }
            let id = if of_requests {
                &created.request_id
            } else {
                &created.work_item_id
            };
            ids.extend(given(id));
        }
    }
    let mut revisions = Vec::new();
    for id in ids {
        if let Some(document) = documents.get(&id).await? {
            let updated_at = document.updated_at().to_owned();
            revisions.push((id, updated_at));
        }
    }
    Ok(revisions)
}
