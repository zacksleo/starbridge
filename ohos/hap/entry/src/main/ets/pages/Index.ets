// The stage requires a pages profile even when NativeAbility opens its named route.
@Entry
@Component
struct Index {
  build() {
    Column() {
      Text('StarBridge')
    }.width('100%').height('100%').justifyContent(FlexAlign.Center)
  }
}
