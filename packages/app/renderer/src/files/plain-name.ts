/**
 * A file's name as it is drawn (#2541): what an agent called it, without the characters that can make
 * `gpj.exe` read as `exe.jpg` or that nobody sees. The daemon does the same to the name it sends with
 * a file; this is for a name that is on screen before the file is asked for.
 */
export const plainName = (name: string): string => name.replace(/[\p{Cc}\p{Cs}\p{Zl}\p{Zp}\p{Bidi_Control}]/gu, "");
