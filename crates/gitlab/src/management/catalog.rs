use super::{Field, Operation, Output, ValueType};
use reqwest::Method;

pub(super) const fn string(name: &'static str) -> Field {
    Field {
        name,
        kind: ValueType::String,
        required: false,
    }
}

const fn integer(name: &'static str) -> Field {
    Field {
        name,
        kind: ValueType::Integer,
        required: false,
    }
}

const fn boolean(name: &'static str) -> Field {
    Field {
        name,
        kind: ValueType::Boolean,
        required: false,
    }
}

const fn ids(name: &'static str) -> Field {
    Field {
        name,
        kind: ValueType::Ids,
        required: false,
    }
}

const fn required(field: Field) -> Field {
    Field {
        required: true,
        ..field
    }
}

const FILES: Field = Field {
    name: "files",
    kind: ValueType::Files,
    required: true,
};

macro_rules! operation {
    ($name:literal, $description:literal, $method:ident, $path:literal, $output:ident $(, $fields:expr)?) => {
        Operation {
            name: $name,
            description: $description,
            method: Method::$method,
            path: $path,
            output: Output::$output,
            fields: operation!(@fields $($fields)*),
        }
    };
    (@fields) => { &[] };
    (@fields $fields:expr) => { &$fields };
}

const ISSUE_FILTERS: &[Field] = &[
    string("scope"),
    string("state"),
    string("search"),
    string("labels"),
    string("milestone"),
    integer("assignee_id"),
    integer("author_id"),
];
const ISSUE_FIELDS: &[Field] = &[
    string("title"),
    string("description"),
    string("labels"),
    integer("milestone_id"),
    ids("assignee_ids"),
    string("due_date"),
    boolean("confidential"),
];
const MR_FILTERS: &[Field] = &[
    string("scope"),
    string("state"),
    string("search"),
    string("labels"),
    string("milestone"),
    integer("assignee_id"),
    integer("reviewer_id"),
    integer("author_id"),
    string("source_branch"),
    string("target_branch"),
];

pub const READ_OPERATIONS: &[Operation] = &[
    Operation {
        fields: MR_FILTERS,
        ..operation!(
            "merge_requests",
            "List global or project merge requests",
            GET,
            "merge_requests",
            Page
        )
    },
    operation!(
        "merge_request",
        "Get merge request details or poll rebase status",
        GET,
        "projects/:project/merge_requests/:iid",
        Json,
        [boolean("include_rebase_in_progress")]
    ),
    operation!(
        "projects",
        "List projects you belong to",
        GET,
        "projects",
        Page,
        [string("search"), boolean("membership")]
    ),
    operation!(
        "branches",
        "List project branches",
        GET,
        "projects/:project/repository/branches",
        Page,
        [string("search")]
    ),
    operation!(
        "tree",
        "List entries in a repository directory",
        GET,
        "projects/:project/repository/tree",
        Page,
        [string("ref"), string("path")]
    ),
    operation!(
        "commits",
        "List project commits",
        GET,
        "projects/:project/repository/commits",
        Page,
        [
            string("ref_name"),
            string("path"),
            string("since"),
            string("until")
        ]
    ),
    operation!(
        "pipelines",
        "List project pipelines",
        GET,
        "projects/:project/pipelines",
        Page,
        [string("ref"), string("status")]
    ),
    operation!(
        "jobs",
        "List jobs in a pipeline",
        GET,
        "projects/:project/pipelines/:pipeline_id/jobs",
        Page
    ),
    operation!(
        "mr_discussions",
        "List merge request discussions",
        GET,
        "projects/:project/merge_requests/:iid/discussions",
        Page
    ),
    operation!(
        "mr_commits",
        "List merge request commits",
        GET,
        "projects/:project/merge_requests/:iid/commits",
        Page
    ),
    operation!(
        "mr_pipelines",
        "List merge request pipelines",
        GET,
        "projects/:project/merge_requests/:iid/pipelines",
        Page
    ),
    operation!(
        "job_trace",
        "Read the end of a CI job log",
        GET,
        "projects/:project/jobs/:job_id/trace",
        Text
    ),
    Operation {
        fields: ISSUE_FILTERS,
        ..operation!(
            "issues",
            "List global or project issues",
            GET,
            "issues",
            Page
        )
    },
    operation!(
        "issue",
        "Get a project issue",
        GET,
        "projects/:project/issues/:iid",
        Json
    ),
    operation!(
        "issue_notes",
        "List comments on an issue",
        GET,
        "projects/:project/issues/:iid/notes",
        Page
    ),
    operation!(
        "issue_label_events",
        "List an issue's label changes",
        GET,
        "projects/:project/issues/:iid/resource_label_events",
        Page
    ),
    operation!(
        "search",
        "Search GitLab globally or in a group or project",
        GET,
        "search",
        Page,
        [
            required(string("scope")),
            required(string("search")),
            string("ref")
        ]
    ),
    operation!(
        "labels",
        "List project labels",
        GET,
        "projects/:project/labels",
        Page,
        [string("search"), boolean("include_ancestor_groups")]
    ),
    operation!(
        "label",
        "Get a project label",
        GET,
        "projects/:project/labels/:label_id",
        Json
    ),
    operation!(
        "milestones",
        "List project milestones",
        GET,
        "projects/:project/milestones",
        Page,
        [string("state"), string("title"), string("search")]
    ),
    operation!(
        "milestone",
        "Get a project milestone",
        GET,
        "projects/:project/milestones/:milestone_id",
        Json
    ),
    operation!(
        "groups",
        "List accessible GitLab groups",
        GET,
        "groups",
        Page,
        [
            string("search"),
            boolean("all_available"),
            boolean("top_level_only")
        ]
    ),
    operation!("group", "Get a GitLab group", GET, "groups/:group", Json),
    operation!(
        "group_members",
        "List group members, including inherited members",
        GET,
        "groups/:group/members/all",
        Page,
        [string("query")]
    ),
    operation!(
        "project_members",
        "List project members, including inherited members",
        GET,
        "projects/:project/members/all",
        Page,
        [string("query")]
    ),
    operation!(
        "tags",
        "List project Git tags",
        GET,
        "projects/:project/repository/tags",
        Page,
        [string("search"), string("order_by"), string("sort")]
    ),
    operation!(
        "tag",
        "Get a project Git tag",
        GET,
        "projects/:project/repository/tags/:tag_name",
        Json
    ),
    operation!(
        "releases",
        "List project releases",
        GET,
        "projects/:project/releases",
        Page,
        [string("order_by"), string("sort")]
    ),
    operation!(
        "release",
        "Get a project release",
        GET,
        "projects/:project/releases/:tag_name",
        Json
    ),
    operation!(
        "pipeline_schedules",
        "List project pipeline schedules",
        GET,
        "projects/:project/pipeline_schedules",
        Page,
        [string("scope")]
    ),
    operation!(
        "wikis",
        "List GitLab project wiki pages",
        GET,
        "projects/:project/wikis",
        LocalPage,
        [boolean("with_content")]
    ),
    operation!(
        "wiki",
        "Get a GitLab project wiki page",
        GET,
        "projects/:project/wikis/:slug",
        Json
    ),
    operation!(
        "environments",
        "List project environments",
        GET,
        "projects/:project/environments",
        Page,
        [string("name"), string("search")]
    ),
    operation!(
        "environment",
        "Get a project environment",
        GET,
        "projects/:project/environments/:environment_id",
        Json
    ),
    operation!(
        "deployments",
        "List project deployments",
        GET,
        "projects/:project/deployments",
        Page,
        [
            string("environment"),
            string("status"),
            string("order_by"),
            string("sort")
        ]
    ),
    operation!(
        "deployment",
        "Get a project deployment",
        GET,
        "projects/:project/deployments/:deployment_id",
        Json
    ),
    operation!(
        "snippets",
        "List your snippets or a project's snippets",
        GET,
        "snippets",
        Page
    ),
    operation!(
        "snippet",
        "Get a personal or project snippet",
        GET,
        "snippets/:snippet_id",
        Json
    ),
    operation!(
        "snippet_raw",
        "Read the end of a snippet's raw content",
        GET,
        "snippets/:snippet_id/raw",
        Text
    ),
    operation!(
        "snippet_file",
        "Read a file in a multi-file snippet",
        GET,
        "snippets/:snippet_id/files/:ref/:file_path/raw",
        Text
    ),
];

pub const WRITE_OPERATIONS: &[Operation] = &[
    Operation {
        fields: ISSUE_FIELDS,
        ..operation!(
            "issue_create",
            "Create a GitLab issue (title required)",
            POST,
            "projects/:project/issues",
            Json
        )
    },
    Operation {
        fields: ISSUE_FIELDS,
        ..operation!(
            "issue_update",
            "Edit, close or reopen an issue",
            PUT,
            "projects/:project/issues/:iid",
            Json
        )
    },
    operation!(
        "issue_comment",
        "Post an issue comment",
        POST,
        "projects/:project/issues/:iid/notes",
        Json,
        [required(string("body"))]
    ),
    operation!(
        "mr_rebase",
        "Queue a merge request rebase",
        PUT,
        "projects/:project/merge_requests/:iid/rebase",
        Json,
        [boolean("skip_ci")]
    ),
    operation!(
        "label_create",
        "Create a project label",
        POST,
        "projects/:project/labels",
        Json,
        [
            required(string("name")),
            required(string("color")),
            string("description"),
            integer("priority")
        ]
    ),
    operation!(
        "label_update",
        "Edit a project label",
        PUT,
        "projects/:project/labels/:label_id",
        Json,
        [
            string("new_name"),
            string("color"),
            string("description"),
            integer("priority")
        ]
    ),
    operation!(
        "milestone_create",
        "Create a project milestone",
        POST,
        "projects/:project/milestones",
        Json,
        [
            required(string("title")),
            string("description"),
            string("start_date"),
            string("due_date")
        ]
    ),
    operation!(
        "milestone_update",
        "Edit a project milestone",
        PUT,
        "projects/:project/milestones/:milestone_id",
        Json,
        [
            string("title"),
            string("description"),
            string("start_date"),
            string("due_date"),
            string("state_event")
        ]
    ),
    operation!(
        "pipeline_retry",
        "Retry failed or canceled pipeline jobs",
        POST,
        "projects/:project/pipelines/:pipeline_id/retry",
        Json
    ),
    operation!(
        "pipeline_cancel",
        "Cancel a pipeline",
        POST,
        "projects/:project/pipelines/:pipeline_id/cancel",
        Json
    ),
    operation!(
        "branch_create",
        "Create a branch from a ref",
        POST,
        "projects/:project/repository/branches",
        Json,
        [required(string("branch")), required(string("ref"))]
    ),
    operation!(
        "file_create",
        "Commit a new repository file",
        POST,
        "projects/:project/repository/files/:file_path",
        Json,
        [
            required(string("branch")),
            required(string("content")),
            required(string("commit_message")),
            string("encoding")
        ]
    ),
    operation!(
        "file_update",
        "Commit a repository file update",
        PUT,
        "projects/:project/repository/files/:file_path",
        Json,
        [
            required(string("branch")),
            required(string("content")),
            required(string("commit_message")),
            string("encoding"),
            string("last_commit_id")
        ]
    ),
    operation!(
        "file_delete",
        "Commit a repository file deletion",
        DELETE,
        "projects/:project/repository/files/:file_path",
        Empty,
        [
            required(string("branch")),
            required(string("commit_message")),
            string("last_commit_id")
        ]
    ),
    operation!(
        "wiki_create",
        "Create a GitLab wiki page",
        POST,
        "projects/:project/wikis",
        Json,
        [
            required(string("title")),
            required(string("content")),
            string("format")
        ]
    ),
    operation!(
        "wiki_update",
        "Edit a GitLab wiki page",
        PUT,
        "projects/:project/wikis/:slug",
        Json,
        [string("title"), string("content"), string("format")]
    ),
    operation!(
        "snippet_create",
        "Create a personal or project snippet",
        POST,
        "snippets",
        Json,
        [
            required(string("title")),
            string("description"),
            string("visibility"),
            FILES
        ]
    ),
    operation!(
        "snippet_update",
        "Edit a personal or project snippet",
        PUT,
        "snippets/:snippet_id",
        Json,
        [
            string("title"),
            string("description"),
            string("visibility"),
            Field {
                required: false,
                ..FILES
            }
        ]
    ),
];
