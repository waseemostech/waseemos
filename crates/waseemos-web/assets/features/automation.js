import { $, node, toast } from "../core/dom.js";
import { state, log } from "../core/state.js";
let gateway;
const openRuns = new Set();
async function loadRuns(jobId, container) {
  container.replaceChildren(
    node("p", { class: "tiny subtle" }, "Loading persisted runs…"),
  );
  try {
    const result = await gateway.request("cron.runs", {
      job_id: jobId,
      limit: 10,
    });
    const runs = Array.isArray(result.runs) ? result.runs : [];
    if (!runs.length) {
      container.replaceChildren(
        node("p", { class: "tiny subtle" }, "No runs recorded yet."),
      );
      return;
    }
    container.replaceChildren(
      ...runs.map((run) =>
        node(
          "div",
          { class: "job-run-row" },
          node("span", { class: "tag neutral" }, String(run.status).toUpperCase()),
          node(
            "span",
            { class: "tiny" },
            `${run.trigger} · ${new Date(run.started_at).toLocaleString()}` +
              (run.duration_ms != null ? ` · ${run.duration_ms} ms` : ""),
          ),
          run.delivery_status
            ? node("span", { class: "tiny subtle" }, `Delivery: ${run.delivery_status}`)
            : null,
          run.error ? node("span", { class: "tiny job-error" }, run.error) : null,
        ),
      ),
    );
  } catch (error) {
    container.replaceChildren(node("p", { class: "tiny job-error" }, error.message));
  }
}
export async function loadJobs() {
  if (!gateway.ready) return;
  const jobs = await gateway.request("cron.list");
  $("jobs-list").replaceChildren(
    ...jobs.map((job) => {
      const runsContainer = node("div", {
        class: "job-runs",
        hidden: !openRuns.has(job.id),
      });
      if (openRuns.has(job.id)) loadRuns(job.id, runsContainer);
      return node(
        "article",
        { class: "job" },
        node(
          "div",
          { class: "job-main" },
          node("h3", {}, job.name),
          node("div", { class: "job-schedule" }, job.schedule),
          node("p", {}, job.prompt),
          node(
            "p",
            { class: "tiny" },
            "Next: " +
              (job.next_run
                ? new Date(job.next_run).toLocaleString()
                : "not scheduled") +
              " · Runs: " +
              job.run_count,
          ),
          job.last_error
            ? node("p", { class: "job-error" }, job.last_error)
            : null,
          runsContainer,
        ),
        node(
          "div",
          { class: "job-actions" },
          node(
            "span",
            { class: "tag neutral" },
            job.enabled ? "ENABLED" : "DISABLED",
          ),
          node(
            "button",
            {
              class: "button secondary small",
              type: "button",
              onclick: async (event) => {
                const btn = event.currentTarget;
                btn.disabled = true;
                try {
                  await gateway.request("cron.update", {
                    job_id: job.id,
                    enabled: !job.enabled,
                  });
                  log(
                    `${job.enabled ? "Disabled" : "Enabled"} automation: ${job.name}`,
                  );
                  await loadJobs();
                } catch (error) {
                  toast(error.message, true);
                } finally {
                  btn.disabled = false;
                }
              },
            },
            job.enabled ? "Disable" : "Enable",
          ),
          node(
            "button",
            {
              class: "button secondary small",
              type: "button",
              onclick: async (event) => {
                const btn = event.currentTarget;
                btn.disabled = true;
                try {
                  const queued = await gateway.request("cron.run", {
                    job_id: job.id,
                  });
                  toast(
                    "Job queued by the scheduler" +
                      (queued.run_id ? " · run " + queued.run_id.slice(0, 8) : ""),
                  );
                  log("Scheduled job queued: " + job.name);
                  await loadJobs();
                } catch (error) {
                  toast(error.message, true);
                } finally {
                  btn.disabled = false;
                }
              },
            },
            "Run now",
          ),
          node(
            "button",
            {
              class: "text-button",
              type: "button",
              onclick: () => {
                if (openRuns.has(job.id)) {
                  openRuns.delete(job.id);
                  runsContainer.hidden = true;
                } else {
                  openRuns.add(job.id);
                  runsContainer.hidden = false;
                  loadRuns(job.id, runsContainer);
                }
              },
            },
            "Runs",
          ),
          node(
            "button",
            {
              class: "text-button danger",
              type: "button",
              onclick: async () => {
                if (!confirm("Delete the persisted automation " + job.name + "?"))
                  return;
                try {
                  const result = await gateway.request("cron.delete", {
                    job_id: job.id,
                  });
                  openRuns.delete(job.id);
                  await loadJobs();
                  if (result.deleted) log("Deleted automation: " + job.name);
                  else toast("Job was already deleted; refreshed the list");
                } catch (error) {
                  toast(error.message, true);
                }
              },
            },
            "Delete",
          ),
        ),
      );
    }),
  );
  if (!jobs.length)
    $("jobs-list").append(
      node(
        "p",
        { class: "empty-note" },
        "No automations yet. Create a schedule to run an actual agent task.",
      ),
    );
}
export function initAutomation(rpc) {
  gateway = rpc;
  $("refresh-jobs").onclick = () =>
    loadJobs().catch((error) => toast(error.message, true));
  $("create-job").onclick = () => {
    if (!gateway.ready) {
      toast("Connect to the gateway first", true);
      return;
    }
    $("job-dialog").showModal();
  };
  $("close-job").onclick = () => $("job-dialog").close();
  $("job-form").onsubmit = async (event) => {
    event.preventDefault();
    if (state.busy) {
      toast("Wait for the current run to finish", true);
      return;
    }
    const submit = event.submitter || $("job-form").querySelector('button[type="submit"]');
    if (submit) submit.disabled = true;
    const name = $("job-name").value.trim();
    const schedule = $("job-schedule").value.trim();
    const prompt = $("job-prompt").value.trim();
    try {
      await gateway.request("cron.create", { name, schedule, prompt });
      $("job-dialog").close();
      $("job-name").value = "";
      $("job-prompt").value = "";
      await loadJobs();
      log("Created persisted automation: " + name);
      toast("Automation created");
    } catch (error) {
      toast(error.message, true);
    } finally {
      if (submit) submit.disabled = false;
    }
  };
}
