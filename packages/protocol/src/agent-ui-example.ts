/**
 * Agent-designed UI: the worked example `ui.catalog` hands a designer (#1965, ADR 0014). It is
 * the "Active work" dashboard of the design, and the same document as the fixture
 * `fixtures/agent-ui-v1/valid/active-work.json` (a test holds the two equal). It lives in a
 * module because the catalog is served by code that reads no file.
 */
import type { UiViewSpec } from "./agent-ui-spec.js";

export const UI_EXAMPLE_SPEC: UiViewSpec = {
  spec: {
    major: 1,
    minor: 0,
  },
  title: "Active work",
  summary: "What is running, what is waiting on a person, and how busy the agents are.",
  data: {
    waiting: {
      source: "inputs.list",
      limit: 20,
    },
    slots: {
      source: "agents.sessionSlots",
    },
    week: {
      source: "runs.countByStatus",
      params: {
        roots: true,
        createdWithin: "P7D",
      },
    },
    active: {
      source: "runs.list",
      params: {
        status: ["running", "waiting", "blocked", "held"],
        roots: true,
      },
      limit: 50,
    },
    byWorkflow: {
      source: "runs.countByWorkflow",
      params: {
        status: ["running", "waiting"],
      },
    },
    agents: {
      source: "agents.list",
    },
    failed: {
      source: "runs.list",
      params: {
        status: ["failed"],
        roots: true,
        createdWithin: "P1D",
      },
      limit: 10,
    },
  },
  root: {
    id: "root",
    kind: "stack",
    children: [
      {
        id: "top",
        kind: "grid",
        columns: 3,
        children: [
          {
            id: "waiting-stat",
            kind: "stat",
            label: "Waiting on you",
            value: {
              data: "waiting",
              field: "$count",
            },
            noun: "input",
          },
          {
            id: "slots-stat",
            kind: "stat",
            label: "Agent sessions in use",
            value: {
              data: "slots",
              field: "inUse",
            },
            of: {
              data: "slots",
              field: "max",
            },
            noun: "session",
          },
          {
            id: "week-status",
            kind: "status-counts",
            label: "Runs started in the last 7 days",
            data: "week",
          },
        ],
      },
      {
        id: "in-flight",
        kind: "section",
        title: "In flight",
        children: [
          {
            id: "active-table",
            kind: "table",
            data: "active",
            empty: "Nothing is running.",
            columns: [
              {
                field: "run",
                label: "Run",
                as: "object",
              },
              {
                field: "status",
                label: "Status",
                as: "status",
              },
              {
                field: "workflowId",
                label: "Workflow",
                as: "machine",
              },
              {
                field: "waitingOn",
                label: "Waiting on",
                as: "machine",
              },
              {
                field: "startedAt",
                label: "Started",
                as: "time",
              },
              {
                field: "durationMs",
                label: "Elapsed",
                as: "duration",
              },
            ],
          },
        ],
      },
      {
        id: "split",
        kind: "grid",
        columns: 2,
        children: [
          {
            id: "by-workflow",
            kind: "section",
            title: "Active runs by workflow",
            children: [
              {
                id: "workflow-bars",
                kind: "bar-list",
                data: "byWorkflow",
                label: {
                  field: "workflowId",
                  as: "machine",
                },
                value: {
                  field: "count",
                },
                noun: "run",
              },
            ],
          },
          {
            id: "agents-section",
            kind: "section",
            title: "Agents",
            children: [
              {
                id: "agent-list",
                kind: "list",
                data: "agents",
                primary: {
                  field: "agent",
                  as: "object",
                },
                status: {
                  field: "health",
                  as: "health",
                },
                meta: {
                  field: "host",
                  as: "machine",
                },
              },
            ],
          },
        ],
      },
      {
        id: "failed-section",
        kind: "section",
        title: "Failed in the last day",
        children: [
          {
            id: "failed-note",
            kind: "note",
            text: "Root runs only. Open one to see the step that failed.",
          },
          {
            id: "failed-table",
            kind: "table",
            data: "failed",
            empty: "No run failed in the last day.",
            columns: [
              {
                field: "run",
                label: "Run",
                as: "object",
              },
              {
                field: "workflowId",
                label: "Workflow",
                as: "machine",
              },
              {
                field: "errorCode",
                label: "Error",
                as: "machine",
              },
              {
                field: "finishedAt",
                label: "Finished",
                as: "time",
              },
            ],
          },
        ],
      },
    ],
  },
};
