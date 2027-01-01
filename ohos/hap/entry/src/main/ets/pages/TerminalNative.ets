interface NativeTerminal {
  terminalIo(id: string, op: string, data: string, cols: number, rows: number): Promise<string>
}

const library = 'libstarbridge_ohos.so'
export async function nativeTerminal(): Promise<NativeTerminal> {
  const lib: ESObject = await import(library)
  return (typeof lib.terminalIo === 'function' ? lib : lib.default) as NativeTerminal
}

export async function closeTerminal(id: string): Promise<void> {
  const native = await nativeTerminal()
  await native.terminalIo(id, 'close', '', 0, 0)
}
