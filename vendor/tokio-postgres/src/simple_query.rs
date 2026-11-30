use crate::client::{InnerClient, Responses};
use crate::codec::FrontendMessage;
use crate::connection::RequestMessages;
use crate::query::extract_row_affected;
use crate::{Error, SimpleQueryMessage, SimpleQueryRow};
use bytes::Bytes;
use fallible_iterator::FallibleIterator;
use futures_util::Stream;
use log::debug;
use pin_project_lite::pin_project;
use postgres_protocol::message::backend::Message;
use postgres_protocol::message::frontend;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, ready};

/// Information about a column of a single query row.
#[derive(Debug)]
pub struct SimpleColumn {
    name: String,
    type_oid: u32,
}

impl SimpleColumn {
    pub(crate) fn new(name: String, type_oid: u32) -> SimpleColumn {
        SimpleColumn { name, type_oid }
    }

    /// Returns the server type OID without resolving its catalog definition.
    pub fn type_oid(&self) -> u32 { self.type_oid }

    /// Returns the name of the column.
    pub fn name(&self) -> &str {
        &self.name
    }
}

pub async fn simple_query(client: &InnerClient, query: &str) -> Result<SimpleQueryStream, Error> {
    debug!("executing simple query: {query}");

    let buf = encode(client, query)?;
    let responses = client.send(RequestMessages::Single(FrontendMessage::Raw(buf)))?;

    Ok(SimpleQueryStream {
        responses,
        columns: None,
        has_suffix: false, skip_suffix: false,
    })
}

pub async fn query_text<P, I>(client: &InnerClient, query: &str, params: I) -> Result<SimpleQueryStream, Error>
where P: crate::types::BorrowToSql, I: IntoIterator<Item = (P, crate::types::Type)>,
{
    let params = params.into_iter().collect::<Vec<_>>();
    let buf = client.with_buf(|buf| {
        frontend::parse("", query, params.iter().map(|(_, ty)| ty.oid()), buf).map_err(Error::encode)?;
        crate::query::encode_bind_format("", params, "", 0, buf)?;
        frontend::describe(b'P', "", buf).map_err(Error::encode)?;
        frontend::execute("", 0, buf).map_err(Error::encode)?;
        frontend::sync(buf);
        Ok(buf.split().freeze())
    })?;
    let mut responses = client.send(RequestMessages::Single(FrontendMessage::Raw(buf)))?;
    match responses.next().await? { Message::ParseComplete => {}, _ => return Err(Error::unexpected_message()) }
    match responses.next().await? { Message::BindComplete => {}, _ => return Err(Error::unexpected_message()) }
    Ok(SimpleQueryStream { responses, columns: None, has_suffix: false, skip_suffix: false })
}

/// Text results with failure-gated setup in the same Sync group. Prefixes
/// must not return rows; a rejected prefix skips the user's query server-side.
pub async fn query_text_with_prefix<P, I>(client: &InnerClient, query: &str, params: I, prefix: &[&str]) -> Result<SimpleQueryStream, Error>
where P: crate::types::BorrowToSql, I: IntoIterator<Item = (P, crate::types::Type)>,
{
    query_text_surrounded(client, query, params, prefix, &[]).await
}

/// Owned read-only transaction, with rollback in the same protocol exchange.
/// Must only be used on an idle connection with a single read-only statement.
pub async fn query_text_read_only<P,I>(client:&InnerClient,query:&str,params:I)->Result<SimpleQueryStream,Error>
where P:crate::types::BorrowToSql,I:IntoIterator<Item=(P,crate::types::Type)>,
{
    query_text_surrounded(client,query,params,&["BEGIN READ ONLY","SET LOCAL standard_conforming_strings=on"],&["ROLLBACK"]).await
}

/// Owned read-only transaction for products without standard_conforming_strings.
/// Uses exactly BEGIN READ ONLY, the statement, ROLLBACK and one Sync.
pub async fn query_text_read_only_without_string_setup<P,I>(client:&InnerClient,query:&str,params:I)->Result<SimpleQueryStream,Error>
where P:crate::types::BorrowToSql,I:IntoIterator<Item=(P,crate::types::Type)>,
{
    query_text_surrounded(client,query,params,&["BEGIN READ ONLY"],&["ROLLBACK"]).await
}

async fn query_text_surrounded<P,I>(client:&InnerClient,query:&str,params:I,prefix:&[&str],suffix:&[&str])->Result<SimpleQueryStream,Error>
where P:crate::types::BorrowToSql,I:IntoIterator<Item=(P,crate::types::Type)>,
{
    let params = params.into_iter().collect::<Vec<_>>();
    let buf = client.with_buf(|buf| {
        for command in prefix {
            frontend::parse("", command, std::iter::empty(), buf).map_err(Error::encode)?;
            crate::query::encode_bind_format("", std::iter::empty::<(&dyn crate::types::ToSql, crate::types::Type)>(), "", 0, buf)?;
            frontend::execute("", 0, buf).map_err(Error::encode)?;
        }
        frontend::parse("", query, params.iter().map(|(_, ty)| ty.oid()), buf).map_err(Error::encode)?;
        crate::query::encode_bind_format("", params, "", 0, buf)?;
        frontend::describe(b'P', "", buf).map_err(Error::encode)?;
        frontend::execute("", 0, buf).map_err(Error::encode)?;
        for command in suffix {
            frontend::parse("",command,std::iter::empty(),buf).map_err(Error::encode)?;
            crate::query::encode_bind_format("",std::iter::empty::<(&dyn crate::types::ToSql,crate::types::Type)>(),"",0,buf)?;
            frontend::execute("",0,buf).map_err(Error::encode)?;
        }
        frontend::sync(buf);
        Ok(buf.split().freeze())
    })?;
    let mut responses=client.send(RequestMessages::Single(FrontendMessage::Raw(buf)))?;
    for _ in prefix {
        match responses.next().await? {Message::ParseComplete=>{},_=>return Err(Error::unexpected_message())}
        match responses.next().await? {Message::BindComplete=>{},_=>return Err(Error::unexpected_message())}
        match responses.next().await? {Message::CommandComplete(_)=>{},_=>return Err(Error::unexpected_message())}
    }
    match responses.next().await? {Message::ParseComplete=>{},_=>return Err(Error::unexpected_message())}
    match responses.next().await? {Message::BindComplete=>{},_=>return Err(Error::unexpected_message())}
    Ok(SimpleQueryStream{responses,columns:None,has_suffix:!suffix.is_empty(),skip_suffix:false})
}

pub async fn batch_execute(client: &InnerClient, query: &str) -> Result<(), Error> {
    debug!("executing statement batch: {query}");

    let buf = encode(client, query)?;
    let mut responses = client.send(RequestMessages::Single(FrontendMessage::Raw(buf)))?;

    loop {
        match responses.next().await? {
            Message::ReadyForQuery(_) => return Ok(()),
            Message::CommandComplete(_)
            | Message::EmptyQueryResponse
            | Message::RowDescription(_)
            | Message::DataRow(_) => {}
            _ => return Err(Error::unexpected_message()),
        }
    }
}

fn encode(client: &InnerClient, query: &str) -> Result<Bytes, Error> {
    client.with_buf(|buf| {
        frontend::query(query, buf).map_err(Error::encode)?;
        Ok(buf.split().freeze())
    })
}

pin_project! {
    /// A stream of simple query results.
    #[project(!Unpin)]
    pub struct SimpleQueryStream {
        responses: Responses,
        columns: Option<Arc<[SimpleColumn]>>,
        has_suffix: bool,
        skip_suffix: bool,
    }
}

impl Stream for SimpleQueryStream {
    type Item = Result<SimpleQueryMessage, Error>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.project();
        match ready!(this.responses.poll_next(cx)?) {
            Message::CommandComplete(_) if *this.skip_suffix => { cx.waker().wake_by_ref(); Poll::Pending },
            Message::ParseComplete | Message::BindComplete if *this.skip_suffix => { cx.waker().wake_by_ref(); Poll::Pending },
            Message::CommandComplete(body) => {
                *this.skip_suffix = *this.has_suffix;
                let rows = extract_row_affected(&body)?;
                Poll::Ready(Some(Ok(SimpleQueryMessage::CommandComplete(rows))))
            }
            Message::EmptyQueryResponse => {
                Poll::Ready(Some(Ok(SimpleQueryMessage::CommandComplete(0))))
            }
            Message::RowDescription(body) => {
                let columns: Arc<[SimpleColumn]> = body
                    .fields()
                    .map(|f| Ok(SimpleColumn::new(f.name().to_string(), f.type_oid())))
                    .collect::<Vec<_>>()
                    .map_err(Error::parse)?
                    .into();

                *this.columns = Some(columns.clone());
                Poll::Ready(Some(Ok(SimpleQueryMessage::RowDescription(columns))))
            }
            Message::DataRow(body) => {
                let row = match &this.columns {
                    Some(columns) => SimpleQueryRow::new(columns.clone(), body)?,
                    None => return Poll::Ready(Some(Err(Error::unexpected_message()))),
                };
                Poll::Ready(Some(Ok(SimpleQueryMessage::Row(row))))
            }
            // Portal description for DML/transaction statements has no columns.
            // Keep consuming this response; no extra request/Sync is needed.
            Message::NoData => { cx.waker().wake_by_ref(); Poll::Pending },
            Message::ReadyForQuery(_) => Poll::Ready(None),
            _ => Poll::Ready(Some(Err(Error::unexpected_message()))),
        }
    }
}
