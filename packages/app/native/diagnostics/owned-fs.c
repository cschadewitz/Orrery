/*
 * Directory-bound new-file creation for Orrery's own file executor on macOS and Windows (#1034).
 *
 * One call, off the main thread: open the anchor (the nearest existing directory the decision
 * saw) and check it by identity on the open handle; make each missing directory through the
 * open directory above it and continue through a handle to it; create the file exclusively
 * through the last one and write every byte. No path is resolved from the root after the anchor
 * is opened. Nothing is cleaned up.
 *
 * create(anchor, identity, names, file, content) -> Promise<{ code, message }>, where `identity`
 * is `dev:ino` as Node's bigint stat reports it, and `code` is one of:
 *   0 created and written;
 *   1 not dispatched: the anchor is not the bound directory, or a name already exists, before
 *     anything was made;
 *   2 failed without effect: an error before anything was made;
 *   3 effect unknown: a failure after a directory or the file was made.
 * The promise rejects only for a call that breaks the argument contract.
 */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE
#elif !defined(_WIN32) && !defined(_GNU_SOURCE)
#define _GNU_SOURCE
#endif
#include <node_api.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <winternl.h>
#else
#include <errno.h>
#include <fcntl.h>
#include <sys/stat.h>
#include <unistd.h>
#endif

#define MAX_NAMES 256
#define MAX_NAME_BYTES 255
#define MAX_ANCHOR_BYTES 32767
#define MAX_CONTENT_BYTES (512u * 1024u * 1024u)

enum { CREATED = 0, NOT_DISPATCHED = 1, NO_EFFECT = 2, EFFECT_UNKNOWN = 3 };

typedef struct {
  napi_async_work work;
  napi_deferred deferred;
  char *anchor;
  char identity[64];
  char *names[MAX_NAMES];
  size_t name_count;
  char *file;
  uint8_t *content;
  size_t length;
  int code;
  char message[256];
} owned_job;

static void job_free(owned_job *job) {
  if (!job) return;
  free(job->anchor);
  for (size_t i = 0; i < job->name_count; i++) free(job->names[i]);
  free(job->file);
  free(job->content);
  free(job);
}

static void finish(owned_job *job, int code, const char *message) {
  job->code = code;
  snprintf(job->message, sizeof(job->message), "%s", message);
}

/* A failure after `made` is an unknown effect; before it, the given code. */
static void fail(owned_job *job, bool made, int before, const char *message) {
  finish(job, made ? EFFECT_UNKNOWN : before, message);
}

#ifndef _WIN32

static void identity_of(const struct stat *st, char *out, size_t size) {
  snprintf(out, size, "%llu:%llu", (unsigned long long)(uint64_t)st->st_dev, (unsigned long long)(uint64_t)st->st_ino);
}

static bool write_all(int fd, const uint8_t *bytes, size_t length) {
  size_t at = 0;
  while (at < length) {
    ssize_t n = write(fd, bytes + at, length - at);
    if (n < 0 && errno == EINTR) continue;
    if (n <= 0) return false;
    at += (size_t)n;
  }
  return true;
}

static void execute(napi_env env, void *data) {
  (void)env;
  owned_job *job = (owned_job *)data;
  bool made = false;
  int dir = open(job->anchor, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
  if (dir < 0) {
    if (errno == ENOENT || errno == ENOTDIR || errno == ELOOP)
      finish(job, NOT_DISPATCHED, "the directory changed before the file was created");
    else finish(job, NO_EFFECT, "the directory could not be opened");
    return;
  }
  struct stat anchor;
  char id[64];
  if (fstat(dir, &anchor) != 0) {
    close(dir);
    finish(job, NO_EFFECT, "the directory could not be examined");
    return;
  }
  identity_of(&anchor, id, sizeof(id));
  if (!S_ISDIR(anchor.st_mode) || anchor.st_ino == 0 || strcmp(id, job->identity) != 0) {
    close(dir);
    finish(job, NOT_DISPATCHED, "the directory changed before the file was created");
    return;
  }
  for (size_t i = 0; i < job->name_count; i++) {
    if (mkdirat(dir, job->names[i], 0777) != 0) {
      int error = errno;
      close(dir);
      fail(job, made, error == EEXIST ? NOT_DISPATCHED : NO_EFFECT,
           error == EEXIST ? "a directory appeared before the file was created" : "a directory could not be made");
      return;
    }
    made = true;
    int next = openat(dir, job->names[i], O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
    close(dir);
    if (next < 0) {
      finish(job, EFFECT_UNKNOWN, "a directory made for the file could not be opened through the directory above it");
      return;
    }
    struct stat st;
    /* A directory on the anchor's device: not a link (O_NOFOLLOW), not a mount point. */
    if (fstat(next, &st) != 0 || !S_ISDIR(st.st_mode) || st.st_dev != anchor.st_dev) {
      close(next);
      finish(job, EFFECT_UNKNOWN, "what was opened in place of a directory made for the file is not that directory");
      return;
    }
    dir = next;
  }
  int fd = openat(dir, job->file, O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_NONBLOCK | O_NOCTTY | O_CLOEXEC, 0666);
  int error = errno;
  close(dir);
  if (fd < 0) {
    fail(job, made, error == EEXIST || error == ELOOP ? NOT_DISPATCHED : NO_EFFECT,
         error == EEXIST || error == ELOOP ? "a file appeared before it was created" : "the file could not be created");
    return;
  }
  bool written = write_all(fd, job->content, job->length);
  if (close(fd) != 0) written = false;
  if (!written) finish(job, EFFECT_UNKNOWN, "the write stopped before all of the content was written");
  else finish(job, CREATED, "");
}

#else /* _WIN32 */

#ifndef STATUS_OBJECT_NAME_COLLISION
#define STATUS_OBJECT_NAME_COLLISION ((NTSTATUS)0xC0000035L)
#endif
#ifndef STATUS_FILE_IS_A_DIRECTORY
#define STATUS_FILE_IS_A_DIRECTORY ((NTSTATUS)0xC00000BAL)
#endif
#ifndef STATUS_NOT_A_DIRECTORY
#define STATUS_NOT_A_DIRECTORY ((NTSTATUS)0xC0000103L)
#endif

/* Something is already at the name: a file, a directory, or a link or junction (never followed). */
static bool name_taken(NTSTATUS status) {
  return status == STATUS_OBJECT_NAME_COLLISION || status == STATUS_FILE_IS_A_DIRECTORY ||
         status == STATUS_NOT_A_DIRECTORY;
}

#ifndef OBJ_CASE_INSENSITIVE
#define OBJ_CASE_INSENSITIVE 0x00000040L
#endif
#ifndef NT_SUCCESS
#define NT_SUCCESS(status) (((NTSTATUS)(status)) >= 0)
#endif
#ifndef FILE_CREATE
#define FILE_CREATE 0x00000002
#endif
#ifndef FILE_DIRECTORY_FILE
#define FILE_DIRECTORY_FILE 0x00000001
#endif
#ifndef FILE_NON_DIRECTORY_FILE
#define FILE_NON_DIRECTORY_FILE 0x00000040
#endif
#ifndef FILE_SYNCHRONOUS_IO_NONALERT
#define FILE_SYNCHRONOUS_IO_NONALERT 0x00000020
#endif
#ifndef FILE_OPEN_REPARSE_POINT
#define FILE_OPEN_REPARSE_POINT 0x00200000
#endif

static wchar_t *wide(const char *utf8) {
  int n = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, utf8, -1, NULL, 0);
  if (n <= 0) return NULL;
  wchar_t *out = (wchar_t *)calloc((size_t)n, sizeof(wchar_t));
  if (out && MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, utf8, -1, out, n) != n) {
    free(out);
    return NULL;
  }
  return out;
}

/* `dev:ino` as libuv reports it: the volume serial number and the file index. */
static bool handle_identity(HANDLE h, char *out, size_t size, DWORD *attributes) {
  BY_HANDLE_FILE_INFORMATION info;
  if (!GetFileInformationByHandle(h, &info)) return false;
  unsigned long long index = ((unsigned long long)info.nFileIndexHigh << 32) | info.nFileIndexLow;
  snprintf(out, size, "%lu:%llu", (unsigned long)info.dwVolumeSerialNumber, index);
  *attributes = info.dwFileAttributes;
  return index != 0;
}

/* Make `name` (one component) under the held `root`; a directory handle or the file's. */
static NTSTATUS create_under(HANDLE root, const char *name, bool directory, HANDLE *out) {
  wchar_t *w = wide(name);
  if (!w) return (NTSTATUS)0xC000000DL; /* STATUS_INVALID_PARAMETER */
  UNICODE_STRING us;
  us.Buffer = w;
  us.Length = (USHORT)(wcslen(w) * sizeof(wchar_t));
  us.MaximumLength = us.Length;
  OBJECT_ATTRIBUTES oa;
  InitializeObjectAttributes(&oa, &us, OBJ_CASE_INSENSITIVE, root, NULL);
  IO_STATUS_BLOCK io;
  ACCESS_MASK access = directory ? (FILE_LIST_DIRECTORY | FILE_ADD_FILE | FILE_ADD_SUBDIRECTORY | FILE_TRAVERSE |
                                    FILE_READ_ATTRIBUTES | SYNCHRONIZE)
                                 : (FILE_GENERIC_WRITE | FILE_READ_ATTRIBUTES | SYNCHRONIZE);
  ULONG options = FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_REPARSE_POINT |
                  (directory ? FILE_DIRECTORY_FILE : FILE_NON_DIRECTORY_FILE);
  /* Shared for reading and writing, never for delete: what is held cannot be renamed away. */
  NTSTATUS status = NtCreateFile(out, access, &oa, &io, NULL, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ | FILE_SHARE_WRITE,
                                 FILE_CREATE, options, NULL, 0);
  free(w);
  return status;
}

static void execute(napi_env env, void *data) {
  (void)env;
  owned_job *job = (owned_job *)data;
  bool made = false;
  HANDLE held[MAX_NAMES + 1];
  size_t count = 0;
  /* A drive path is opened in its \\?\ form, so a long one is not cut at MAX_PATH. */
  bool drive = ((job->anchor[0] | 0x20) >= 'a' && (job->anchor[0] | 0x20) <= 'z') && job->anchor[1] == ':' &&
               job->anchor[2] == '\\';
  wchar_t *named = wide(job->anchor);
  wchar_t *anchor = NULL;
  if (named) {
    size_t n = wcslen(named);
    anchor = (wchar_t *)calloc(n + 5, sizeof(wchar_t));
    if (anchor) {
      if (drive) wcscpy(anchor, L"\\\\?\\");
      wcscat(anchor, named);
    }
    free(named);
  }
  if (!anchor) {
    finish(job, NO_EFFECT, "the directory could not be named");
    return;
  }
  HANDLE dir = CreateFileW(anchor, FILE_LIST_DIRECTORY | FILE_ADD_FILE | FILE_ADD_SUBDIRECTORY | FILE_TRAVERSE |
                                       FILE_READ_ATTRIBUTES | SYNCHRONIZE,
                           FILE_SHARE_READ | FILE_SHARE_WRITE, NULL, OPEN_EXISTING,
                           FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT, NULL);
  free(anchor);
  if (dir == INVALID_HANDLE_VALUE) {
    DWORD error = GetLastError();
    if (error == ERROR_FILE_NOT_FOUND || error == ERROR_PATH_NOT_FOUND || error == ERROR_DIRECTORY)
      finish(job, NOT_DISPATCHED, "the directory changed before the file was created");
    else finish(job, NO_EFFECT, "the directory could not be opened");
    return;
  }
  held[count++] = dir;
  char id[64];
  DWORD attributes = 0;
  if (!handle_identity(dir, id, sizeof(id), &attributes) || !(attributes & FILE_ATTRIBUTE_DIRECTORY) ||
      (attributes & FILE_ATTRIBUTE_REPARSE_POINT) || strcmp(id, job->identity) != 0) {
    finish(job, NOT_DISPATCHED, "the directory changed before the file was created");
    goto done;
  }
  for (size_t i = 0; i < job->name_count; i++) {
    HANDLE next = INVALID_HANDLE_VALUE;
    NTSTATUS status = create_under(dir, job->names[i], true, &next);
    if (!NT_SUCCESS(status)) {
      bool exists = name_taken(status);
      fail(job, made, exists ? NOT_DISPATCHED : NO_EFFECT,
           exists ? "a directory appeared before the file was created" : "a directory could not be made");
      goto done;
    }
    /* The handle is the very directory just made: the next level is bound to it outright. */
    made = true;
    held[count++] = next;
    dir = next;
  }
  {
    HANDLE file = INVALID_HANDLE_VALUE;
    NTSTATUS status = create_under(dir, job->file, false, &file);
    if (!NT_SUCCESS(status)) {
      bool exists = name_taken(status);
      fail(job, made, exists ? NOT_DISPATCHED : NO_EFFECT,
           exists ? "a file appeared before it was created" : "the file could not be created");
      goto done;
    }
    bool written = true;
    size_t at = 0;
    while (at < job->length) {
      DWORD chunk = (DWORD)((job->length - at) > 0x40000000u ? 0x40000000u : (job->length - at));
      DWORD n = 0;
      if (!WriteFile(file, job->content + at, chunk, &n, NULL) || n == 0) {
        written = false;
        break;
      }
      at += n;
    }
    if (!CloseHandle(file)) written = false;
    if (!written) finish(job, EFFECT_UNKNOWN, "the write stopped before all of the content was written");
    else finish(job, CREATED, "");
  }
done:
  while (count > 0) CloseHandle(held[--count]);
}

#endif

static void complete(napi_env env, napi_status status, void *data) {
  owned_job *job = (owned_job *)data;
  napi_value result, code, message;
  if (status == napi_ok && napi_create_object(env, &result) == napi_ok &&
      napi_create_int32(env, job->code, &code) == napi_ok &&
      napi_create_string_utf8(env, job->message, NAPI_AUTO_LENGTH, &message) == napi_ok &&
      napi_set_named_property(env, result, "code", code) == napi_ok &&
      napi_set_named_property(env, result, "message", message) == napi_ok) {
    napi_resolve_deferred(env, job->deferred, result);
  } else {
    napi_value error = NULL, text = NULL;
    napi_create_string_utf8(env, "owned-fs: the operation could not be completed", NAPI_AUTO_LENGTH, &text);
    napi_create_error(env, NULL, text, &error);
    napi_reject_deferred(env, job->deferred, error);
  }
  napi_delete_async_work(env, job->work);
  job_free(job);
}

/* A UTF-8 string argument of at most `max` bytes, copied; NULL when it is not one. */
static char *string_arg(napi_env env, napi_value value, size_t max) {
  napi_valuetype type;
  size_t length = 0;
  if (napi_typeof(env, value, &type) != napi_ok || type != napi_string ||
      napi_get_value_string_utf8(env, value, NULL, 0, &length) != napi_ok || length == 0 || length > max)
    return NULL;
  char *out = (char *)malloc(length + 1);
  size_t copied = 0;
  if (!out || napi_get_value_string_utf8(env, value, out, length + 1, &copied) != napi_ok || copied != length ||
      strlen(out) != length) {
    free(out);
    return NULL;
  }
  return out;
}

/* One path component: never empty, `.`, `..`, or holding a separator. */
static bool component(const char *name) {
  if (!name || !strcmp(name, ".") || !strcmp(name, "..")) return false;
  for (const char *c = name; *c; c++) {
    if (*c == '/') return false;
#ifdef _WIN32
    if (*c == '\\' || *c == ':') return false;
#endif
  }
  return true;
}

static napi_value create(napi_env env, napi_callback_info info) {
  napi_value args[5], promise, resource;
  size_t count = 5;
  owned_job *job = NULL;
  char *identity = NULL;
  bool is_array = false, is_buffer = false;
  uint32_t names = 0;
  void *bytes = NULL;
  size_t length = 0;
  if (napi_get_cb_info(env, info, &count, args, NULL, NULL) != napi_ok || count != 5) goto invalid;
  job = (owned_job *)calloc(1, sizeof(*job));
  if (!job) goto invalid;
  job->anchor = string_arg(env, args[0], MAX_ANCHOR_BYTES);
  identity = string_arg(env, args[1], sizeof(job->identity) - 1);
  if (!job->anchor || !identity) goto invalid;
  memcpy(job->identity, identity, strlen(identity) + 1);
  free(identity);
  identity = NULL;
  if (napi_is_array(env, args[2], &is_array) != napi_ok || !is_array ||
      napi_get_array_length(env, args[2], &names) != napi_ok || names > MAX_NAMES)
    goto invalid;
  for (uint32_t i = 0; i < names; i++) {
    napi_value item;
    if (napi_get_element(env, args[2], i, &item) != napi_ok) goto invalid;
    job->names[i] = string_arg(env, item, MAX_NAME_BYTES);
    job->name_count = i + 1;
    if (!component(job->names[i])) goto invalid;
  }
  job->file = string_arg(env, args[3], MAX_NAME_BYTES);
  if (!component(job->file)) goto invalid;
  if (napi_is_buffer(env, args[4], &is_buffer) != napi_ok || !is_buffer ||
      napi_get_buffer_info(env, args[4], &bytes, &length) != napi_ok || length > MAX_CONTENT_BYTES)
    goto invalid;
  job->length = length;
  job->content = (uint8_t *)malloc(length ? length : 1);
  if (!job->content) goto invalid;
  if (length) memcpy(job->content, bytes, length);
  if (napi_create_promise(env, &job->deferred, &promise) != napi_ok) goto invalid;
  if (napi_create_string_utf8(env, "orrery-owned-fs-create", NAPI_AUTO_LENGTH, &resource) != napi_ok ||
      napi_create_async_work(env, NULL, resource, execute, complete, job, &job->work) != napi_ok ||
      napi_queue_async_work(env, job->work) != napi_ok) {
    napi_value error = NULL, text = NULL;
    napi_create_string_utf8(env, "owned-fs: the operation could not be queued", NAPI_AUTO_LENGTH, &text);
    napi_create_error(env, NULL, text, &error);
    napi_reject_deferred(env, job->deferred, error);
    if (job->work) napi_delete_async_work(env, job->work);
    job_free(job);
  }
  return promise;
invalid:
  free(identity);
  job_free(job);
  napi_throw_type_error(env, NULL, "owned-fs: invalid arguments");
  return NULL;
}

static napi_value initialize(napi_env env, napi_value exports) {
  napi_value fn, version;
  if (napi_create_function(env, "create", NAPI_AUTO_LENGTH, create, NULL, &fn) != napi_ok ||
      napi_set_named_property(env, exports, "create", fn) != napi_ok ||
      napi_create_uint32(env, 1, &version) != napi_ok ||
      napi_set_named_property(env, exports, "ownedFsVersion", version) != napi_ok)
    return NULL;
  return exports;
}

NAPI_MODULE(NODE_GYP_MODULE_NAME, initialize)
