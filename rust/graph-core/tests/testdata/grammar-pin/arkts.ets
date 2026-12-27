// Valid ArkTS constructs, read through the projection onto TypeScript.
// pin: class Item
// pin: class Card
// pin: field Card.items
// pin: method Card.pressed
// pin: method Card.build
// pin: function anim
// pin: interface Tracked
// pin: class Plain
// pin: function helper
import router from '@ohos.router'
@Observed
class Item { id: string = ''; constructor(id: string) { this.id = id } }
@Reusable
@Component
struct Card<T> {
  @Link value: number
  @BuilderParam content: () => void = this.defaultContent
  @StorageLink('k') stored: number = 0
  @Consume('ctx') ctx: string
  @Watch('onChange') @State items: Item[] = []
  onChange(): void { this.stored++ }
  @Builder defaultContent() { Text('none') }
  @Styles pressed() { .backgroundColor(Color.Red).opacity(0.5) }
  build() {
    Column({ space: 10 }) {
      if (this.value > 0) {
        Text(`v=${this.value}`).fontSize(12).flexGrow()
      } else {
        Blank()
      }
      List<Item>() {
        ForEach(this.items, (item: Item, index: number) => {
          ListItem() { Text(item.id) }
        }, (item: Item) => item.id)
      }
      .layoutWeight(1)
      Button('go')
        .onClick(() => { router.pushUrl({ url: 'pages/Next' }) })
      TextInput({ text: $$this.ctx })
      this.content()
    }
    .width('100%').stateStyles({ pressed: this.pressed })
  }
}
@AnimatableExtend(Text) function anim(size: number) { .fontSize(size) }
@interface Tracked { level: number = 1 }
export default struct Plain { build() { Row() {} } }
export function helper(): number { return 1 }
