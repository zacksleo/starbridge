import { closeTerminal } from '../pages/TerminalNative'
import { AbilityConstant, Want, autoStartupManager } from '@kit.AbilityKit'
import { NativeAbility } from '@ohos-rs/ability'
import { window } from '@kit.ArkUI'
import { statusBarManager } from '@kit.DeskTopExtensionKit'
import { image } from '@kit.ImageKit'
import { fileIo as fs, fileUri, picker, Watcher, WatchEvent } from '@kit.CoreFileKit'
import { BusinessError } from '@kit.BasicServicesKit'

interface TerminalRequest {
  id: string
  peer: string
}

interface PickerRequest {
  scope: string
  op: string
  name: string
}

export default class EntryAbility extends NativeAbility {
  public moduleName: string = 'starbridge_ohos'
  private watcher?: Watcher
  private inTray: boolean = false
  private launchedAtBoot: boolean = false

  async onCreate(want: Want, launchParam: AbilityConstant.LaunchParam): Promise<void> {
    this.launchedAtBoot = launchParam.launchReason === AbilityConstant.LaunchReason.AUTO_STARTUP
    await super.onCreate(want, launchParam)
  }

  async onWindowStageCreate(stage: window.WindowStage): Promise<void> {
    const win = stage.getMainWindowSync()
    await win.setWindowLayoutFullScreen(false)
    await super.onWindowStageCreate(stage)
    try {
      this.watchRequests(stage)
    } catch (err) {
      console.error('StarBridge request watcher failed', JSON.stringify(err))
    }
    try {
      await this.addTray(win)
    } catch (err) {
      console.error('StarBridge tray setup failed', JSON.stringify(err))
    }
  }

  private async addTray(win: window.Window): Promise<void> {
    const bytes = await this.context.resourceManager.getMediaContent($r('app.media.icon').id)
    const source = image.createImageSource(bytes.buffer as ArrayBuffer)
    const icon = await source.createPixelMap({ desiredSize: { width: 20, height: 20 } })
    await source.release()
    const item: statusBarManager.StatusBarItem = {
      icons: { white: icon, black: icon },
      hoverTips: 'StarBridge',
      quickOperation: { title: 'StarBridge', height: 80, abilityName: '' },
      statusBarGroupMenu: [[
        { title: '打开 StarBridge', menuAction: { abilityName: 'EntryAbility', moduleName: 'entry' } },
        { title: '退出窗口应用', menuCode: 'exit', menuAction: { abilityName: '', notifyOnly: true } }
      ]]
    }
    statusBarManager.on('statusBarIconClick', () => {
      if (this.inTray) {
        this.context.startAbility({ bundleName: this.context.abilityInfo.bundleName, abilityName: 'EntryAbility' })
      }
    })
    statusBarManager.on('rightMenuClick', (event) => {
      if (this.inTray && event.data?.['menuCode'] === 'exit') {
        this.inTray = false
        // Let the status-bar popup close before destroying its owning ability.
        statusBarManager.removeFromStatusBar(this.context, () => {
          this.context.terminateSelf()
        })
      }
    })
    statusBarManager.addToStatusBar(this.context, item, (error: BusinessError) => {
      if (error) {
        console.error('StarBridge tray registration failed', error.code, error.message)
        return
      }
      this.inTray = true
      if (this.launchedAtBoot) {
        this.launchedAtBoot = false
        win.minimize().catch((err: Error) => console.warn('StarBridge minimize', err.message))
      }
      console.info('StarBridge tray registered')
    })
    win.on('windowWillClose', async (): Promise<boolean> => {
      if (!this.inTray) {
        return false
      }
      await win.minimize()
      return true
    })
  }

  // Rust publishes each request atomically with rename. Watch only the private directory.
  private watchRequests(stage: window.WindowStage): void {
    const base = this.context.filesDir + '/StarBridge'
    if (!fs.accessSync(base)) {
      fs.mkdirSync(base, true)
    }
    this.watcher = fs.createWatcher(base, 0x80, (event: WatchEvent) => {
      const path = event.fileName
      if (path.startsWith(base + '/terminal-') && path.endsWith('.json')) {
        this.createTerminal(stage, path).catch((err: Error) => console.error('StarBridge window', err.message))
      } else if (path.startsWith(base + '/picker-') && path.endsWith('.json')) {
        this.pick(path, base + '/transfers/').catch((err: Error) => console.error('StarBridge picker', err.message))
      }
    })
    this.watcher.start()
  }

  private async createTerminal(stage: window.WindowStage, path: string): Promise<void> {
    let child: window.Window | undefined
    let error = ''
    try {
      const request = JSON.parse(fs.readTextSync(path)) as TerminalRequest
      fs.unlinkSync(path)
      const parent = stage.getMainWindowSync().getWindowProperties().windowRect
      const offset = 44 + ((await stage.getSubWindow()).length % 6) * 28
      child = await stage.createSubWindowWithOptions('ssh-' + request.id, {
        title: 'SSH · ' + request.peer, decorEnabled: true, isModal: false,
        maximizeSupported: true, zLevelAboveParentLoosened: true,
        windowRect: { left: parent.left + offset, top: parent.top + offset,
          width: Math.min(1440, Math.max(860, parent.width - 90)),
          height: Math.min(960, Math.max(540, parent.height - 100)) }
      })
      child.on('windowEvent', (event: window.WindowEventType) => {
        if (event === window.WindowEventType.WINDOW_DESTROYED) {
          closeTerminal(request.id).catch((err: Error) => console.error('StarBridge terminal close', err.message))
        }
      })
      await child.setWindowLayoutFullScreen(false)
      const storage = new LocalStorage()
      storage.setOrCreate<string>("terminalId", request.id)
      await child.loadContent('pages/Terminal', storage)
      await child.showWindow()
    } catch (err) {
      error = (err as Error).message || '无法创建终端窗口'
      await child?.destroyWindow().catch(() => {})
    }
    this.reply(path, error)
  }

  onForeground(): void {
    autoStartupManager.getAutoStartupStatusForSelf().then((enabled: boolean) => {
      const file = fs.openSync(this.context.filesDir + '/startup-state', fs.OpenMode.CREATE | fs.OpenMode.WRITE_ONLY | fs.OpenMode.TRUNC)
      try {
        fs.writeSync(file.fd, enabled ? '1' : '0')
      } finally {
        fs.closeSync(file)
      }
    }).catch((err: Error) => console.warn('StarBridge startup status', err.message))
  }

  private async pick(path: string, root: string): Promise<void> {
    const view = new picker.DocumentViewPicker(this.context)
    let error = ''
    try {
      const request = JSON.parse(fs.readTextSync(path)) as PickerRequest
      fs.unlinkSync(path)
      if (!/^[0-9a-f]{64}$/.test(request.scope)) {
        throw new Error('文件目录无效')
      }
      const folder = root + request.scope + '/'
      if (request.op === 'import') {
        const choices = await view.select({ maxSelectNumber: 1 })
        if (!choices.length) {
          throw new Error('已取消')
        }
        const name = new fileUri.FileUri(choices[0]).name
        if (!this.validName(name) || fs.accessSync(folder + name)) {
          throw new Error('文件名无效或传输区已有同名文件')
        }
        const file = await fs.open(choices[0], fs.OpenMode.READ_ONLY)
        try {
          await fs.copyFile(file.fd, folder + name)
        } finally {
          await fs.close(file)
        }
      } else if (request.op === 'export' && this.validName(request.name)) {
        const targets = await view.save({ newFileNames: [request.name] })
        if (!targets.length) {
          throw new Error('已取消')
        }
        const file = await fs.open(targets[0], fs.OpenMode.WRITE_ONLY | fs.OpenMode.TRUNC)
        try {
          await fs.copyFile(folder + request.name, file.fd)
        } finally {
          await fs.close(file)
        }
      } else {
        throw new Error('文件名无效')
      }
    } catch (err) {
      error = (err as Error).message || '文件选择失败'
    }
    this.reply(path, error)
  }

  private reply(path: string, error: string): void {
    const file = fs.openSync(path + '.tmp', fs.OpenMode.CREATE | fs.OpenMode.WRITE_ONLY)
    try {
      fs.writeSync(file.fd, error ? JSON.stringify({ error: error }) : '{}')
    } finally {
      fs.closeSync(file)
    }
    fs.renameSync(path + '.tmp', path.slice(0, -5) + '.result')
  }

  private validName(name: string): boolean {
    return name.length > 0 && name.trim() === name && name !== '.' && name !== '..' && !name.includes('/') && !name.includes('\\')
  }

  onDestroy(): void {
    try {
      this.watcher?.stop()
      statusBarManager.off('rightMenuClick')
      statusBarManager.off('statusBarIconClick')
      if (this.inTray) {
        statusBarManager.removeFromStatusBar(this.context)
      }
    } catch (err) {
      console.error('StarBridge cleanup failed', JSON.stringify(err))
    } finally {
      super.onDestroy()
    }
  }
}
