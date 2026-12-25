//! The fake GitHub's answers: its JSON, its routes, the rate budget, the entity tags and the faults.

use async_trait::async_trait;
use bytes::Bytes;
use orrery_base::{Json, Result, json};
use orrery_fetch::{Fetch, FetchError, Headers, Request, Response, Url};
use orrery_js::{json, regexp, uri};
use sha2::{Digest, Sha256};

use super::*;

const HOUR: i64 = 3_600_000;
const MAX_PER_PAGE: usize = 100;

/// One request, from this process or from a connection.
pub(super) struct Asked<'a> {
    pub method: &'a str,
    pub url: &'a Url,
    pub headers: &'a Headers,
    pub body: &'a [u8],
}

pub(super) struct Answer {
    pub status: u16,
    pub body: Option<Json>,
    pub headers: Vec<(&'static str, String)>,
}

impl Answer {
    fn ok(body: Json) -> Self {
        Answer {
            status: 200,
            body: Some(body),
            headers: Vec::new(),
        }
    }

    fn error(status: u16, message: impl Into<String>) -> Self {
        Answer {
            status,
            body: Some(json!({ "message": message.into() })),
            headers: Vec::new(),
        }
    }

    pub fn text(&self) -> String {
        self.body.as_ref().map(json::stringify).unwrap_or_default()
    }
}

type Routed = std::result::Result<Answer, Answer>;

fn not_found() -> Answer {
    Answer::error(404, "Not Found")
}

struct Call {
    method: String,
    path: String,
    query: Vec<(String, String)>,
    user_id: i64,
    write: bool,
    visible: Option<Vec<i64>>,
    body: Option<Json>,
}

impl Call {
    fn query(&self, name: &str) -> Option<&str> {
        self.query
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    fn sees(&self, repository_id: i64) -> bool {
        self.visible.as_ref().is_none_or(|ids| ids.contains(&repository_id))
    }
}

impl FakeGitHub {
    fn base(&self) -> Url {
        Url::parse(&self.url()).unwrap()
    }

    fn user_json(state: &State, id: i64) -> Json {
        let user = &state.users[&id];
        json!({ "login": user.login, "id": id, "node_id": user.node_id, "type": user.r#type, "site_admin": false })
    }

    fn repository_json(state: &State, repository: &FakeRepository) -> Json {
        json!({
            "id": repository.id,
            "node_id": repository.node_id,
            "name": repository.name,
            "full_name": format!("{}/{}", repository.owner, repository.name),
            "owner": Self::user_json(state, repository.owner_id),
            "private": false,
            "fork": false,
            "default_branch": repository.default_branch,
            "html_url": format!("https://github.test/{}/{}", repository.owner, repository.name),
        })
    }

    fn label_json(label: &FakeLabel) -> Json {
        json!({ "id": label.id, "node_id": label.node_id, "name": label.name })
    }

    fn html(state: &State, repository_id: i64, rest: &str) -> String {
        let repository = &state.repositories[&repository_id];
        format!("https://github.test/{}/{}/{rest}", repository.owner, repository.name)
    }

    fn pull_json(state: &State, pull: &FakePullRequest) -> Json {
        let base = &state.repositories[&pull.repository_id];
        let head = pull.head_repository_id.and_then(|id| state.repositories.get(&id));
        let labels: Vec<Json> = pull
            .label_ids
            .iter()
            .map(|id| Self::label_json(&state.labels[id]))
            .collect();
        json!({
            "id": pull.id,
            "node_id": pull.node_id,
            "number": pull.number,
            "state": if pull.open { "open" } else { "closed" },
            "draft": pull.draft,
            "title": pull.title,
            "user": Self::user_json(state, pull.author_id),
            "labels": labels,
            "head": {
                "label": format!("{}:{}", head.map_or("unknown", |head| &head.owner), pull.head_ref),
                "ref": pull.head_ref,
                "sha": pull.head_sha,
                "repo": head.map(|head| Self::repository_json(state, head)),
            },
            "base": {
                "label": format!("{}:{}", base.owner, pull.base_ref),
                "ref": pull.base_ref,
                "repo": Self::repository_json(state, base),
            },
            "html_url": Self::html(state, pull.repository_id, &format!("pull/{}", pull.number)),
            "created_at": pull.created_at,
            "updated_at": pull.updated_at,
        })
    }

    fn review_json(state: &State, review: &FakeReview) -> Json {
        let mut value = json!({
            "id": review.id,
            "node_id": review.node_id,
            "user": Self::user_json(state, review.user_id),
            "body": review.body,
            "state": review.state,
            "commit_id": review.commit_id,
        });
        if let Some(at) = &review.submitted_at {
            value["submitted_at"] = json!(at);
        }
        let page = format!("pull/{}#pullrequestreview-{}", review.pull_number, review.id);
        value["html_url"] = json!(Self::html(state, review.repository_id, &page));
        value
    }

    fn review_comment_json(state: &State, comment: &FakeReviewComment) -> Json {
        let mut value = json!({
            "id": comment.id,
            "node_id": comment.node_id,
            "pull_request_review_id": comment.review_id,
            "user": Self::user_json(state, comment.user_id),
            "body": comment.body,
            "path": comment.path,
            "line": comment.line,
            "side": "RIGHT",
            "commit_id": comment.commit_id,
            "original_commit_id": comment.commit_id,
            "created_at": comment.created_at,
            "updated_at": comment.updated_at,
            "html_url": Self::html(
                state,
                comment.repository_id,
                &format!("pull/{}#discussion_r{}", comment.pull_number, comment.id),
            ),
        });
        if let Some(id) = comment.in_reply_to_id {
            value["in_reply_to_id"] = json!(id);
        }
        value
    }

    fn issue_comment_json(state: &State, comment: &FakeIssueComment) -> Json {
        json!({
            "id": comment.id,
            "node_id": comment.node_id,
            "user": Self::user_json(state, comment.user_id),
            "body": comment.body,
            "created_at": comment.created_at,
            "updated_at": comment.updated_at,
            "html_url": Self::html(
                state,
                comment.repository_id,
                &format!("pull/{}#issuecomment-{}", comment.number, comment.id),
            ),
        })
    }

    // ---- request handling ----

    fn find_repository(&self, state: &State, call: &Call, prefix: &str) -> std::result::Result<i64, Answer> {
        let found = if let Some(id) = prefix.strip_prefix("/repositories/") {
            id.parse().ok().filter(|id| state.repositories.contains_key(id))
        } else {
            let name = prefix["/repos/".len()..].to_lowercase();
            let full_name = |r: &FakeRepository| format!("{}/{}", r.owner, r.name).to_lowercase();
            let found = state.repositories.values().find(|r| full_name(r) == name).map(|r| r.id);
            if found.is_none()
                && let Some(moved) = state.repositories.values().find(|r| r.former_names.contains(&name))
                && call.sees(moved.id)
            {
                let mut url = self.base();
                url.set_path(&format!("/repositories/{}{}", moved.id, &call.path[prefix.len()..]));
                if !call.query.is_empty() {
                    url.query_pairs_mut().extend_pairs(&call.query);
                }
                // A client following a 301 may turn a POST into a GET; GitHub answers writes with 307.
                let mut answer = if call.method == "GET" {
                    Answer::error(301, "Moved Permanently")
                } else {
                    Answer::error(307, "Temporary Redirect")
                };
                answer.headers.push(("location", url.into()));
                return Err(answer);
            }
            found
        };
        found.filter(|id| call.sees(*id)).ok_or_else(not_found)
    }

    fn find_pull<'a>(
        &self,
        state: &'a State,
        call: &Call,
        prefix: &str,
        number: &str,
    ) -> std::result::Result<&'a FakePullRequest, Answer> {
        let repository = self.find_repository(state, call, prefix)?;
        let number = number.parse().map_err(|_| not_found())?;
        state.pulls.get(&(repository, number)).ok_or_else(not_found)
    }

    fn page(&self, call: &Call, items: Vec<Json>) -> Answer {
        let asked = |name: &str, or: usize| {
            let number = call.query(name).and_then(|value| value.parse::<i64>().ok());
            let number = number.filter(|number| *number != 0);
            number.map_or(or, |number| usize::try_from(number).unwrap_or(1))
        };
        let per_page = asked("per_page", self.default_per_page).min(MAX_PER_PAGE);
        let current = asked("page", 1);
        let last = items.len().div_ceil(per_page).max(1);
        let link = |page: usize, rel: &str| {
            let mut url = self.base();
            url.set_path(&call.path);
            let mut query = call.query.clone();
            match query.iter_mut().find(|(key, _)| key == "page") {
                Some((_, value)) => *value = page.to_string(),
                None => query.push(("page".to_owned(), page.to_string())),
            }
            url.query_pairs_mut().extend_pairs(&query);
            format!("<{url}>; rel=\"{rel}\"")
        };
        let mut links = Vec::new();
        if current < last {
            links.extend([link(current + 1, "next"), link(last, "last")]);
        }
        if current > 1 {
            links.extend([link(1, "first"), link(current - 1, "prev")]);
        }
        let mut answer = Answer::ok(
            items
                .into_iter()
                .skip((current - 1) * per_page)
                .take(per_page)
                .collect(),
        );
        if !links.is_empty() {
            answer.headers.push(("link", links.join(", ")));
        }
        answer
    }

    fn route(&self, call: &Call) -> Option<Routed> {
        let paging = ["per_page", "page"];
        let with_state = ["per_page", "page", "state"];
        let repo = r"(\/repos\/[^/]+\/[^/]+|\/repositories\/\d+)";
        let m = |tail: &str| {
            orrery_js::regexp::RegExp::new(&format!("^{repo}{tail}$"), "")
                .unwrap()
                .exec(&call.path)
        };
        let supported = |names: &[&str]| -> std::result::Result<(), Answer> {
            let odd: Vec<&str> = call
                .query
                .iter()
                .map(|(key, _)| key.as_str())
                .filter(|key| !names.contains(key))
                .collect();
            if odd.is_empty() {
                return Ok(());
            }
            let odd = odd.join(", ");
            Err(Answer::error(
                422,
                format!("Validation Failed: the fake does not implement {odd}"),
            ))
        };
        let state = self.state.borrow();
        let get = call.method == "GET";
        if get && call.path == "/user" {
            return Some(supported(&[]).map(|()| Answer::ok(Self::user_json(&state, call.user_id))));
        }
        if get && let Some(login) = call.path.strip_prefix("/users/").filter(|login| !login.contains('/')) {
            let user = uri::decode_component(login).and_then(|login| {
                state
                    .users
                    .values()
                    .find(|user| user.login.eq_ignore_ascii_case(&login))
            });
            return Some(
                user.map(|user| Answer::ok(Self::user_json(&state, user.id)))
                    .ok_or_else(not_found),
            );
        }
        if get && let Some(m) = m("") {
            return Some(supported(&[]).and_then(|()| {
                let id = self.find_repository(&state, call, m.get(1).unwrap())?;
                Ok(Answer::ok(Self::repository_json(&state, &state.repositories[&id])))
            }));
        }
        if get && let Some(m) = m(r"\/labels\/([^/]+)") {
            return Some(supported(&[]).and_then(|()| {
                let id = self.find_repository(&state, call, m.get(1).unwrap())?;
                let name = uri::decode_component(m.get(2).unwrap()).unwrap();
                let mut labels = state.labels.values();
                let label = labels.find(|label| label.repository_id == id && label.name == name);
                let label = label.ok_or_else(not_found)?;
                Ok(Answer::ok(Self::label_json(label)))
            }));
        }
        if get && let Some(m) = m(r"\/pulls") {
            return Some(supported(&with_state).and_then(|()| {
                let id = self.find_repository(&state, call, m.get(1).unwrap())?;
                let wanted = call.query("state").unwrap_or("open");
                if !["open", "closed", "all"].contains(&wanted) {
                    return Err(Answer::error(422, "Validation Failed"));
                }
                let keep = |pull: &&FakePullRequest| {
                    pull.repository_id == id && (wanted == "all" || pull.open == (wanted == "open"))
                };
                let mut pulls: Vec<_> = state.pulls.values().filter(keep).collect();
                pulls.sort_by_key(|pull| std::cmp::Reverse(pull.number));
                Ok(self.page(
                    call,
                    pulls.into_iter().map(|pull| Self::pull_json(&state, pull)).collect(),
                ))
            }));
        }
        if get && let Some(m) = m(r"\/pulls\/(\d+)") {
            return Some(supported(&[]).and_then(|()| {
                let pull = self.find_pull(&state, call, m.get(1).unwrap(), m.get(2).unwrap())?;
                Ok(Answer::ok(Self::pull_json(&state, pull)))
            }));
        }
        if get && let Some(m) = m(r"\/pulls\/(\d+)\/reviews") {
            return Some(supported(&paging).and_then(|()| {
                let pull = self.find_pull(&state, call, m.get(1).unwrap(), m.get(2).unwrap())?;
                let on = |review: &&FakeReview| {
                    (review.repository_id, review.pull_number) == (pull.repository_id, pull.number)
                        && (review.state != "PENDING" || review.user_id == call.user_id)
                };
                let reviews = state.reviews.values().filter(on);
                Ok(self.page(call, reviews.map(|review| Self::review_json(&state, review)).collect()))
            }));
        }
        if get && let Some(m) = m(r"\/pulls\/(\d+)\/comments") {
            return Some(supported(&paging).and_then(|()| {
                let pull = self.find_pull(&state, call, m.get(1).unwrap(), m.get(2).unwrap())?;
                let on = |comment: &&FakeReviewComment| {
                    let pending = state
                        .reviews
                        .get(&comment.review_id)
                        .is_some_and(|r| r.state == "PENDING");
                    (comment.repository_id, comment.pull_number) == (pull.repository_id, pull.number)
                        && (!pending || comment.user_id == call.user_id)
                };
                let comments = state.review_comments.values().filter(on);
                Ok(self.page(call, comments.map(|c| Self::review_comment_json(&state, c)).collect()))
            }));
        }
        let m = m(r"\/issues\/(\d+)\/comments")?;
        if get {
            return Some(supported(&paging).and_then(|()| {
                let pull = self.find_pull(&state, call, m.get(1).unwrap(), m.get(2).unwrap())?;
                let on = |comment: &&FakeIssueComment| {
                    (comment.repository_id, comment.number) == (pull.repository_id, pull.number)
                };
                let comments = state.issue_comments.values().filter(on);
                Ok(self.page(call, comments.map(|c| Self::issue_comment_json(&state, c)).collect()))
            }));
        }
        if call.method != "POST" {
            return None;
        }
        let target = supported(&[]).and_then(|()| {
            let pull = self.find_pull(&state, call, m.get(1).unwrap(), m.get(2).unwrap())?;
            if !call.write {
                return Err(Answer::error(403, "Resource not accessible by personal access token"));
            }
            let body = call
                .body
                .as_ref()
                .and_then(|body| body.get("body"))
                .and_then(Json::as_str);
            let body = body.filter(|body| !body.is_empty());
            let body = body.ok_or_else(|| Answer::error(422, "Validation Failed"))?;
            Ok((pull.repository_id, pull.number, body.to_owned()))
        });
        drop(state);
        Some(target.map(|(repository_id, number, body)| {
            let comment = self.add_issue_comment(repository_id, number, call.user_id, &body);
            let mut answer = Answer::ok(Self::issue_comment_json(&self.state.borrow(), &comment));
            answer.status = 201;
            answer
        }))
    }

    fn rate_headers(token: &Token) -> Vec<(&'static str, String)> {
        vec![
            ("x-ratelimit-limit", token.limit.to_string()),
            ("x-ratelimit-remaining", token.remaining.to_string()),
            ("x-ratelimit-used", (token.limit - token.remaining).to_string()),
            (
                "x-ratelimit-reset",
                ((token.window_start + HOUR + 999) / 1000).to_string(),
            ),
            ("x-ratelimit-resource", "core".to_owned()),
        ]
    }

    fn handle(&self, asked: &Asked<'_>, entry: &mut LoggedRequest) -> Answer {
        let Some(token) = &entry.token else {
            return Answer::error(401, "Requires authentication");
        };
        let query = asked.url.query_pairs().into_owned().collect();
        let call = {
            let mut state = self.state.borrow_mut();
            let Some(known) = state.tokens.get_mut(token) else {
                return Answer::error(401, "Bad credentials");
            };
            if self.now() >= known.window_start + HOUR {
                known.window_start = self.now();
                known.remaining = known.limit;
            }
            if known.remaining <= 0 {
                let message = format!("API rate limit exceeded for user ID {}.", known.user_id);
                let mut answer = Answer::error(403, message);
                answer.headers = Self::rate_headers(known);
                return answer;
            }
            if !asked.body.is_empty() {
                let Ok(body) = json::parse_slice(asked.body) else {
                    let mut answer = Answer::error(400, "Problems parsing JSON");
                    answer.headers = Self::rate_headers(known);
                    return answer;
                };
                entry.body = Some(body);
            }
            Call {
                method: entry.method.clone(),
                path: entry.path.clone(),
                query,
                user_id: known.user_id,
                write: known.write,
                visible: known.repositories.clone(),
                body: entry.body.clone(),
            }
        };
        let routed = self.route(&call).unwrap_or_else(|| Err(not_found()));
        let mut state = self.state.borrow_mut();
        let known = &mut state.tokens[token];
        let mut answer = match routed {
            Err(answer) => {
                known.remaining -= 1;
                answer
            }
            Ok(mut answer) => {
                let text = json::stringify(answer.body.as_ref().unwrap());
                let etag = format!("W/\"{}\"", orrery_js::buffer::to_hex(&Sha256::digest(text)));
                let weak = |tag: &str| tag.trim().trim_start_matches("W/").to_owned();
                let same = entry
                    .if_none_match
                    .iter()
                    .flat_map(|tags| tags.split(','))
                    .any(|tag| weak(tag) == weak(&etag));
                if call.method == "GET" {
                    answer.headers.push(("etag", etag));
                }
                // GitHub does not charge an authenticated 304 to the rate budget.
                if call.method == "GET" && same {
                    answer.status = 304;
                    answer.body = None;
                } else {
                    known.remaining -= 1;
                }
                answer
            }
        };
        answer.headers.extend(Self::rate_headers(known));
        answer
    }

    fn take_fault(&self, entry: &LoggedRequest) -> Option<Fault> {
        let mut state = self.state.borrow_mut();
        let index = state.faults.iter().position(|fault| {
            fault
                .method
                .is_none_or(|method| method.eq_ignore_ascii_case(&entry.method))
                && fault.path.as_ref().is_none_or(|path| *path == entry.path)
                && fault
                    .pattern
                    .is_none_or(|p| orrery_js::regexp::RegExp::new(p, "").unwrap().test(&entry.path))
        })?;
        let fault = state.faults[index].clone();
        state.faults[index].times -= 1;
        if state.faults[index].times == 0 {
            state.faults.remove(index);
        }
        Some(fault)
    }

    /// The answer to one request, which is logged, or `None` when the connection is lost instead.
    pub(super) fn respond(&self, asked: &Asked<'_>) -> Option<Answer> {
        self.request_seq.set(self.request_seq.get() + 1);
        let bearer = asked.headers.get("authorization").unwrap_or_default();
        let bearer = regexp!(r"^(?:bearer|token)\s+(\S+)$", "i").exec(&bearer);
        let mut entry = LoggedRequest {
            seq: self.request_seq.get(),
            method: asked.method.to_uppercase(),
            path: asked.url.path().to_owned(),
            query: asked.url.query_pairs().into_owned().collect(),
            token: bearer.and_then(|bearer| bearer.get(1).map(str::to_owned)),
            if_none_match: asked.headers.get("if-none-match"),
            body: None,
            status: LoggedStatus::Answered(0),
        };
        let fault = self.take_fault(&entry);
        let mut answer = Answer::error(500, "");
        if fault.as_ref().is_none_or(|fault| fault.after_effect) {
            answer = self.handle(asked, &mut entry);
        }
        if let Some(fault) = fault {
            if fault.reset {
                entry.status = LoggedStatus::Reset;
                self.requests.borrow_mut().push(entry);
                return None;
            }
            let status = fault.status.unwrap_or(500);
            answer = Answer::error(status, fault.message.unwrap_or_else(|| fault_message(status, &fault)));
            let mut state = self.state.borrow_mut();
            if let Some(token) = entry.token.as_ref().and_then(|token| state.tokens.get_mut(token)) {
                if fault.rate_limit_exhausted {
                    token.remaining = 0;
                }
                answer.headers.extend(Self::rate_headers(token));
            }
            if let Some(seconds) = fault.retry_after {
                answer.headers.push(("retry-after", seconds.to_string()));
            }
        }
        entry.status = LoggedStatus::Answered(answer.status);
        self.requests.borrow_mut().push(entry);
        if answer.body.is_some() {
            let kind = "application/json; charset=utf-8".to_owned();
            answer.headers.push(("content-type", kind));
        }
        Some(answer)
    }
}

fn fault_message(status: u16, fault: &Fault) -> &'static str {
    match status {
        401 => "Bad credentials",
        _ if fault.rate_limit_exhausted => "API rate limit exceeded.",
        403 | 429 => "You have exceeded a secondary rate limit.",
        500.. => "Server Error",
        _ => "Error",
    }
}

#[async_trait(?Send)]
impl Fetch for FakeGitHub {
    async fn fetch(&self, request: Request) -> Result<Response> {
        request.signal.check()?;
        // A network never answers at once.
        tokio::task::yield_now().await;
        request.signal.check()?;
        let asked = Asked {
            method: &request.method,
            url: &request.url,
            headers: &request.headers,
            body: request.body.as_deref().unwrap_or_default(),
        };
        let answer = self
            .respond(&asked)
            .ok_or_else(|| FetchError::failed("other side closed"))?;
        let headers: Headers = answer.headers.iter().map(|(name, value)| (*name, value)).collect();
        Ok(Response::new(answer.status, headers, Bytes::from(answer.text())))
    }
}
