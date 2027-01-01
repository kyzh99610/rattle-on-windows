// C++ finds the way out of an exception through tables that name places in the code.
#include <atomic>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <map>
#include <regex>
#include <stdexcept>
#include <string>
#include <thread>
#include <vector>

struct Loud { std::string name; ~Loud() { std::cout << "end of " << name << "\n"; } };
static int deep(int n) { Loud l{std::to_string(n)}; if (n == 3) throw std::out_of_range("three"); return deep(n + 1) + 1; }

int main() {
  std::cout << std::unitbuf;
  try { deep(0); } catch (const std::exception &e) { std::cout << "caught " << e.what() << "\n"; }
  try { std::stoi("x"); } catch (const std::invalid_argument &e) { std::cout << "caught " << e.what() << "\n"; }
  std::atomic<int> caught = 0;
  std::vector<std::thread> threads;
  for (int i = 0; i < 8; i++) threads.emplace_back([&] { for (int n = 0; n < 200; n++) try { std::vector<int>(3).at(n + 3); } catch (...) { caught++; } });
  for (auto &t : threads) t.join();
  std::cout << caught << "\n";
  std::ofstream("words.txt") << "one two three two one two";
  std::map<std::string, int> counts;
  std::ifstream in("words.txt");
  for (std::string word; in >> word;) counts[word]++;
  for (auto &[word, n] : counts) std::cout << word << " " << n << "\n";
  std::cout << std::regex_replace("rattle on linux", std::regex("linux$"), "windows") << " " << std::filesystem::file_size("words.txt") << "\n";
  std::filesystem::remove("words.txt");
  throw std::runtime_error("the end");
}
