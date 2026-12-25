/**
 * How this process starts the CLI again, for the stdio shim (#1855): the same node binary and CLI
 * entry, with any module loader flags it was started with (a source checkout runs through `tsx`).
 */
export function cliCommand(): { command: string; args: string[] } {
  return { command: process.execPath, args: [...loaderFlags(), ...(process.argv[1] ? [process.argv[1]] : [])] };
}

/** The module loader flags in `argv`, a Node process's own flags. */
export function loaderFlags(argv: readonly string[] = process.execArgv): string[] {
  const loaders: string[] = [];
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i]!;
    if (/^--(import|loader|experimental-loader|require)=/.test(arg)) loaders.push(arg);
    else if (/^--(import|loader|experimental-loader|require)$/.test(arg) && argv[i + 1] !== undefined)
      loaders.push(arg, argv[++i]!);
  }
  return loaders;
}
