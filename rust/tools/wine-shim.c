/* What Wine 9 does not have of Windows, linked into the programs of windows-test.sh only: Wine ends a program that
 * calls such a function. Never part of a build for Windows.
 *
 * RtlCreateServiceSid knows the one service that Orrery asks for. No C library: what a program links comes first. */
#include <windows.h>
#include <winternl.h>

LONG NTAPI RtlCreateServiceSid(UNICODE_STRING *name, void *sid, ULONG *length) {
  static const struct {
    BYTE revision, count, authority[6];
    DWORD parts[6];
  } installer = {1, 6, {0, 0, 0, 0, 0, 5}, {80, 956008885, 3418522649, 1831038044, 1853292631, 2271478464}};
  static const WCHAR service[] = L"TrustedInstaller";
  const ULONG room = *length;
  if (name->Length != sizeof service - sizeof *service) return (LONG)0xC0000002;
  for (int i = 0; service[i]; i++)
    if (name->Buffer[i] != service[i]) return (LONG)0xC0000002;
  *length = sizeof installer;
  if (room < sizeof installer) return (LONG)0xC0000023;
  for (ULONG i = 0; i < sizeof installer; i++) ((BYTE *)sid)[i] = ((const BYTE *)&installer)[i];
  return 0;
}

LONG(NTAPI *__imp_RtlCreateServiceSid)(UNICODE_STRING *, void *, ULONG *) = RtlCreateServiceSid;
