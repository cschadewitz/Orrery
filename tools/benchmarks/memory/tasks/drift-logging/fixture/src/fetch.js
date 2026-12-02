// syncd: fetching one file.

export function fetchFile(name, read) {
  console.log(`fetch ${name}`);
  return read(name);
}
