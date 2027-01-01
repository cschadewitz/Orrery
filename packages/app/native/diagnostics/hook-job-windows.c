/*
 * A Windows Job Object per command hook (#2073; docs/hooks.md "Containment"), for the hook runner's
 * `job-object` route (packages/agents/src/hook-runner/job-object.ts). Node has no binding for any of
 * these calls.
 *
 * The daemon makes a job, puts Orrery's holder in it before the holder starts anything, and tells
 * the holder to start the hook's program; every process started from inside is born in the job. The
 * job allows no breakaway and ends everything in it when its one handle, the daemon's, closes.
 *
 *   create() -> job
 *   assign(job, pid)          put the process in the job, and check that it is there
 *   others(job, pid) -> { running, unsure }
 *                             processes in the job, without `pid` and Windows' own console host: how
 *                             many run, and how many Windows would not describe just now
 *   active(job) -> n          every process in the job (its accounting's ActiveProcesses)
 *   terminate(job)            end every process in the job
 *   close(job)                close the daemon's handle; the job must not be used again
 *   inheritable(fd) -> bool   for the holder: whether a program it starts would get this descriptor
 *
 * Each throws an Error naming the Win32 call and its error code when that call fails: a caller never
 * mistakes a failure for a count.
 */
#ifndef _WIN32
#error "hook-job-windows.c is Windows only"
#endif
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <io.h>
#include <node_api.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

/* libuv's own, exported by the host executable: a descriptor means what the host's C runtime says. */
__declspec(dllimport) void *uv_get_osfhandle(int fd);

#define MAX_PROCESSES 65536u

typedef struct {
  HANDLE handle;
} hook_job;

static const napi_type_tag JOB_TAG = {0x6f72726572796a6fULL, 0x62686f6f6b323037ULL};

static napi_value fail(napi_env env, const char *what, DWORD error) {
  char message[160];
  snprintf(message, sizeof(message), "hook-job: %s failed (%lu)", what, (unsigned long)error);
  napi_throw_error(env, NULL, message);
  return NULL;
}

static napi_value invalid(napi_env env) {
  napi_throw_type_error(env, NULL, "hook-job: invalid arguments");
  return NULL;
}

static void finalize(napi_env env, void *data, void *hint) {
  (void)env;
  (void)hint;
  hook_job *job = (hook_job *)data;
  if (job->handle) CloseHandle(job->handle);
  free(job);
}

/* The open job in `value`, or NULL. */
static hook_job *job_arg(napi_env env, napi_value value) {
  bool ours = false;
  void *data = NULL;
  napi_valuetype type;
  if (napi_typeof(env, value, &type) != napi_ok || type != napi_object ||
      napi_check_object_type_tag(env, value, &JOB_TAG, &ours) != napi_ok || !ours ||
      napi_unwrap(env, value, &data) != napi_ok)
    return NULL;
  hook_job *job = (hook_job *)data;
  return job && job->handle ? job : NULL;
}

static bool pid_arg(napi_env env, napi_value value, DWORD *pid) {
  double number;
  if (napi_get_value_double(env, value, &number) != napi_ok || !(number >= 1 && number <= 4294967295.0)) return false;
  *pid = (DWORD)number;
  return (double)*pid == number;
}

static napi_value create(napi_env env, napi_callback_info info) {
  (void)info;
  napi_value result;
  hook_job *job = (hook_job *)calloc(1, sizeof(*job));
  if (!job) return fail(env, "calloc", ERROR_NOT_ENOUGH_MEMORY);
  /* No name and no inheritable handle: nothing else opens it by name or is born holding it. */
  job->handle = CreateJobObjectW(NULL, NULL);
  if (!job->handle) {
    DWORD error = GetLastError();
    free(job);
    return fail(env, "CreateJobObject", error);
  }
  JOBOBJECT_EXTENDED_LIMIT_INFORMATION limits;
  memset(&limits, 0, sizeof(limits));
  /* Neither breakaway flag: a child asked to leave the job stays in it, or is not started. */
  limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
  if (!SetInformationJobObject(job->handle, JobObjectExtendedLimitInformation, &limits, sizeof(limits))) {
    DWORD error = GetLastError();
    finalize(env, job, NULL);
    return fail(env, "SetInformationJobObject", error);
  }
  if (napi_create_object(env, &result) != napi_ok || napi_type_tag_object(env, result, &JOB_TAG) != napi_ok ||
      napi_wrap(env, result, job, finalize, NULL, NULL) != napi_ok) {
    finalize(env, job, NULL);
    return invalid(env);
  }
  return result;
}

static napi_value assign(napi_env env, napi_callback_info info) {
  napi_value args[2], result = NULL;
  size_t count = 2;
  DWORD pid;
  hook_job *job;
  if (napi_get_cb_info(env, info, &count, args, NULL, NULL) != napi_ok || count != 2 ||
      !(job = job_arg(env, args[0])) || !pid_arg(env, args[1], &pid))
    return invalid(env);
  HANDLE process = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
  if (!process) return fail(env, "OpenProcess", GetLastError());
  BOOL inside = FALSE;
  const char *what = NULL;
  DWORD error = 0;
  if (!AssignProcessToJobObject(job->handle, process)) {
    error = GetLastError();
    what = "AssignProcessToJobObject";
  } else if (!IsProcessInJob(process, job->handle, &inside) || !inside) {
    error = GetLastError();
    what = "IsProcessInJob";
  }
  CloseHandle(process);
  if (what) return fail(env, what, error);
  napi_get_undefined(env, &result);
  return result;
}

static napi_value count_value(napi_env env, DWORD n) {
  napi_value result = NULL;
  napi_create_uint32(env, (uint32_t)n, &result);
  return result;
}

static napi_value active(napi_env env, napi_callback_info info) {
  napi_value args[1];
  size_t count = 1;
  hook_job *job;
  if (napi_get_cb_info(env, info, &count, args, NULL, NULL) != napi_ok || count != 1 || !(job = job_arg(env, args[0])))
    return invalid(env);
  JOBOBJECT_BASIC_ACCOUNTING_INFORMATION accounting;
  if (!QueryInformationJobObject(job->handle, JobObjectBasicAccountingInformation, &accounting, sizeof(accounting), NULL))
    return fail(env, "QueryInformationJobObject", GetLastError());
  return count_value(env, accounting.ActiveProcesses);
}

typedef enum { NOT_THE_HOOKS, RUNNING, UNSURE } standing;

/*
 * What `pid`, listed in the job, is: one of the hook's still running, or not one: it ended, or it is
 * the console host Windows itself starts for a console program, which outlives the last program on
 * that console by a moment. Windows refuses to open or to name a process that is just ending, that
 * console host included: `UNSURE`, for the caller to ask again, and so is one that has its exit code
 * and is not over yet (a program's children that Windows ends with it, as Node's are). Neither is
 * taken as ended until it is.
 */
static standing stands(HANDLE job, DWORD pid, const wchar_t *console_host) {
  HANDLE process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE, FALSE, pid);
  /* No process has this pid any more: it ended since it was listed. */
  if (!process) return GetLastError() == ERROR_INVALID_PARAMETER ? NOT_THE_HOOKS : UNSURE;
  standing result = RUNNING;
  BOOL inside = FALSE;
  wchar_t image[MAX_PATH + 1];
  DWORD length = MAX_PATH, code = STILL_ACTIVE;
  if (WaitForSingleObject(process, 0) == WAIT_OBJECT_0) result = NOT_THE_HOOKS;
  /* The pid now means a process outside the job: the listed one ended. */
  else if (IsProcessInJob(process, job, &inside) && !inside) result = NOT_THE_HOOKS;
  else if (GetExitCodeProcess(process, &code) && code != STILL_ACTIVE) result = UNSURE;
  /* A path too long for the buffer is not the console host's. */
  else if (!QueryFullProcessImageNameW(process, 0, image, &length))
    result = GetLastError() == ERROR_INSUFFICIENT_BUFFER ? RUNNING : UNSURE;
  else if (length < MAX_PATH && _wcsicmp(image, console_host) == 0) result = NOT_THE_HOOKS;
  CloseHandle(process);
  return result;
}

static napi_value others(napi_env env, napi_callback_info info) {
  napi_value args[2];
  size_t count = 2;
  DWORD holder;
  hook_job *job;
  if (napi_get_cb_info(env, info, &count, args, NULL, NULL) != napi_ok || count != 2 ||
      !(job = job_arg(env, args[0])) || !pid_arg(env, args[1], &holder))
    return invalid(env);
  wchar_t console_host[MAX_PATH + 16];
  UINT length = GetSystemDirectoryW(console_host, MAX_PATH);
  if (length == 0 || length >= MAX_PATH) return fail(env, "GetSystemDirectory", GetLastError());
  wcscpy(console_host + length, L"\\conhost.exe");
  for (DWORD room = 64; room <= MAX_PROCESSES; room *= 4) {
    size_t size = sizeof(JOBOBJECT_BASIC_PROCESS_ID_LIST) + room * sizeof(ULONG_PTR);
    JOBOBJECT_BASIC_PROCESS_ID_LIST *list = (JOBOBJECT_BASIC_PROCESS_ID_LIST *)calloc(1, size);
    if (!list) return fail(env, "calloc", ERROR_NOT_ENOUGH_MEMORY);
    if (!QueryInformationJobObject(job->handle, JobObjectBasicProcessIdList, list, (DWORD)size, NULL)) {
      DWORD error = GetLastError();
      free(list);
      if (error == ERROR_MORE_DATA) continue;
      return fail(env, "QueryInformationJobObject", error);
    }
    if (list->NumberOfProcessIdsInList < list->NumberOfAssignedProcesses) {
      free(list);
      continue;
    }
    DWORD running = 0, unsure = 0;
    for (DWORD i = 0; i < list->NumberOfProcessIdsInList; i++) {
      DWORD pid = (DWORD)list->ProcessIdList[i];
      if (pid == holder) continue;
      standing now = stands(job->handle, pid, console_host);
      if (now == RUNNING) running++;
      else if (now == UNSURE) unsure++;
    }
    free(list);
    napi_value result = NULL;
    if (napi_create_object(env, &result) != napi_ok ||
        napi_set_named_property(env, result, "running", count_value(env, running)) != napi_ok ||
        napi_set_named_property(env, result, "unsure", count_value(env, unsure)) != napi_ok)
      return invalid(env);
    return result;
  }
  return fail(env, "QueryInformationJobObject", ERROR_MORE_DATA);
}

static napi_value terminate(napi_env env, napi_callback_info info) {
  napi_value args[1], result = NULL;
  size_t count = 1;
  hook_job *job;
  if (napi_get_cb_info(env, info, &count, args, NULL, NULL) != napi_ok || count != 1 || !(job = job_arg(env, args[0])))
    return invalid(env);
  if (!TerminateJobObject(job->handle, 1)) return fail(env, "TerminateJobObject", GetLastError());
  napi_get_undefined(env, &result);
  return result;
}

static napi_value close_job(napi_env env, napi_callback_info info) {
  napi_value args[1], result = NULL;
  size_t count = 1;
  hook_job *job;
  if (napi_get_cb_info(env, info, &count, args, NULL, NULL) != napi_ok || count != 1 || !(job = job_arg(env, args[0])))
    return invalid(env);
  HANDLE handle = job->handle;
  job->handle = NULL;
  if (!CloseHandle(handle)) return fail(env, "CloseHandle", GetLastError());
  napi_get_undefined(env, &result);
  return result;
}

static napi_value inheritable(napi_env env, napi_callback_info info) {
  napi_value args[1], result = NULL;
  size_t count = 1;
  int32_t fd;
  DWORD flags = 0;
  if (napi_get_cb_info(env, info, &count, args, NULL, NULL) != napi_ok || count != 1 ||
      napi_get_value_int32(env, args[0], &fd) != napi_ok || fd < 0)
    return invalid(env);
  HANDLE handle = (HANDLE)uv_get_osfhandle(fd);
  if (handle == INVALID_HANDLE_VALUE || !handle) return fail(env, "uv_get_osfhandle", ERROR_INVALID_HANDLE);
  if (!GetHandleInformation(handle, &flags)) return fail(env, "GetHandleInformation", GetLastError());
  napi_get_boolean(env, (flags & HANDLE_FLAG_INHERIT) != 0, &result);
  return result;
}

static napi_value initialize(napi_env env, napi_value exports) {
  const struct {
    const char *name;
    napi_callback fn;
  } functions[] = {{"create", create},       {"assign", assign},   {"others", others},          {"active", active},
                   {"terminate", terminate}, {"close", close_job}, {"inheritable", inheritable}};
  napi_value value;
  for (size_t i = 0; i < sizeof(functions) / sizeof(functions[0]); i++)
    if (napi_create_function(env, functions[i].name, NAPI_AUTO_LENGTH, functions[i].fn, NULL, &value) != napi_ok ||
        napi_set_named_property(env, exports, functions[i].name, value) != napi_ok)
      return NULL;
  if (napi_create_uint32(env, 1, &value) != napi_ok ||
      napi_set_named_property(env, exports, "hookJobVersion", value) != napi_ok)
    return NULL;
  return exports;
}

NAPI_MODULE(NODE_GYP_MODULE_NAME, initialize)
