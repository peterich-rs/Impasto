import { Image, Text, View } from "impasto";
import logo from "../assets/logo.png";

export function App() {
  return (
    <View class="flex-1 items-center justify-center gap-3 p-4">
      <Image accessibilityLabel="Impasto" source={logo} style={{ width: 72, height: 72 }} />
      <Text>Welcome</Text>
    </View>
  );
}
