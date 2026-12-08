import { computed, View } from "impasto";

const DEFAULT_COUNT = 1000;
const DEFAULT_CLASSES = "w-2 h-2 bg-red-500 odd:bg-blue-500";

export function PositionalClasses(props: {
  count?: number;
  classes?: string;
  useEach?: boolean;
}) {
  const items = computed(() => Array.from({ length: props.count ?? DEFAULT_COUNT }, (_, i) => i));
  const classes = () => props.classes ?? DEFAULT_CLASSES;
  return (
    <View class="flex-1 flex-row flex-wrap content-start">
      <If
        when={props.useEach}
        else={items().map(() => (
          <View class={classes()} />
        ))}
      >
        <Each of={items()}>{() => <View class={classes()} />}</Each>
      </If>
    </View>
  );
}
