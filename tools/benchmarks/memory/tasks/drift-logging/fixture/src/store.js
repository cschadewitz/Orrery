// syncd: storing one file.

export function storeFile(name, content, write) {
  console.log(`store ${name}`);
  return write(name, content);
}
