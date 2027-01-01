import { webview } from '@kit.ArkWeb'

import { nativeTerminal } from './TerminalNative'

// The native window owns one session. The local page cannot choose a target or another session.
class TerminalPort {
  id: string = ''
  controller: webview.WebviewController = new webview.WebviewController()

  post(seq: number, op: string, data: string, cols: number, rows: number): void {
    if (!Number.isSafeInteger(seq) || !['read', 'write', 'resize'].includes(op)) {
      return
    }
    this.dispatch(seq, op, data, cols, rows).catch(() => {
      // A pending read can finish after the child window has gone away.
    })
  }

  private async dispatch(seq: number, op: string, data: string, cols: number, rows: number): Promise<void> {
    let result = 'null'
    let message = ''
    try {
      const native = await nativeTerminal()
      result = await native.terminalIo(this.id, op, data, cols, rows)
    } catch (err) {
      message = (err as Error).message || 'SSH 连接失败'
    }
    await this.controller.runJavaScript(`window.terminalReply(${seq},${result},${JSON.stringify(message)})`)
  }
}

@Entry
@Component
struct Terminal {
  @LocalStorageProp('terminalId') terminalId: string = ''
  private port: TerminalPort = new TerminalPort()

  aboutToAppear(): void {
    this.port.id = this.terminalId
  }

  build() {
    Column() {
      Web({ src: $rawfile('terminal/terminal.html'), controller: this.port.controller })
        .javaScriptAccess(true)
        .javaScriptProxy({ object: this.port, name: 'starbridge', methodList: ['post'], controller: this.port.controller })
        .fileAccess(false)
        .blockNetwork(true)
        .width('100%')
        .height('100%')
    }.width('100%').height('100%').backgroundColor('#101720')
  }
}
