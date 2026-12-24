package main

import (
	"bytes"
	"cmp"
	"crypto/sha256"
	"encoding/json"
	"fmt"
	"go/ast"
	"go/parser"
	"go/token"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
)

type file struct {
	path string
	tree *ast.File
}

type location struct {
	path  string
	name  string
	start int
	end   int
}

func (loc location) fields() []any {
	return []any{loc.path, loc.name, loc.start, loc.end}
}

func git(root string, args ...string) []byte {
	command := exec.Command("git", append([]string{"-C", root}, args...)...)
	output, err := command.Output()
	if err != nil {
		panic(err)
	}
	return output
}

func functions(root string) []map[string]any {
	repo := filepath.Base(root)
	tree := strings.TrimSpace(string(git(root, "rev-parse", "HEAD^{tree}")))
	positions := token.NewFileSet()
	var files []file
	defs := make(map[string][]location)
	packageKey := func(f file, name string) string {
		return filepath.Dir(f.path) + ":" + f.tree.Name.Name + ":" + name
	}
	locate := func(f file, decl *ast.FuncDecl) location {
		return location{f.path, decl.Name.Name, positions.Position(decl.Pos()).Line, positions.Position(decl.End()).Line}
	}
	for _, raw := range bytes.Split(git(root, "ls-files", "-z", "--", "*.go"), []byte{0}) {
		path := string(raw)
		if path == "" || strings.HasSuffix(path, "_test.go") {
			continue
		}
		node, err := parser.ParseFile(positions, filepath.Join(root, path), nil, 0)
		if err != nil {
			panic(err)
		}
		f := file{path, node}
		files = append(files, f)
		for _, decl := range node.Decls {
			if fn, ok := decl.(*ast.FuncDecl); ok && fn.Recv == nil {
				key := packageKey(f, fn.Name.Name)
				defs[key] = append(defs[key], locate(f, fn))
			}
		}
	}

	var cases []map[string]any
	for _, f := range files {
		for _, decl := range f.tree.Decls {
			fn, ok := decl.(*ast.FuncDecl)
			if !ok || fn.Body == nil {
				continue
			}
			owner := locate(f, fn)
			calls := make(map[int][]*ast.CallExpr)
			ast.Inspect(fn.Body, func(node ast.Node) bool {
				switch node := node.(type) {
				case *ast.FuncLit:
					return false
				case *ast.CallExpr:
					row := positions.Position(node.Fun.Pos()).Line
					calls[row] = append(calls[row], node)
				}
				return true
			})
			for line, matches := range calls {
				if len(matches) != 1 {
					continue
				}
				call := matches[0]
				// Parser object resolution catches locals and same-file bindings.
				// Resolve the remaining bare identifier within the same Go package.
				ident, ok := call.Fun.(*ast.Ident)
				if !ok || ident.Obj != nil {
					continue
				}
				targets := defs[packageKey(f, ident.Name)]
				if len(targets) != 1 || targets[0].path == f.path {
					continue
				}
				target := targets[0]
				identity := sha256.Sum256([]byte(fmt.Sprintf("%s:%s:%d", tree, f.path, line)))
				id := fmt.Sprintf("%s/%x", repo, identity[:8])
				cases = append(cases, map[string]any{
					"id": id, "repo": repo, "tree": tree,
					"caller": owner.fields(), "callee": target.fields(),
					"site": []int{line, positions.Position(call.End()).Line},
					"en":   fmt.Sprintf("Show the call on line %d in %s in `%s` and the full implementation of the called function.", line, owner.name, f.path),
					"zh":   fmt.Sprintf("查看 `%s` 的 %s 在第 %d 行的调用和被调用函数的完整实现。", f.path, owner.name, line),
				})
			}
		}
	}

	slices.SortFunc(cases, func(a, b map[string]any) int {
		return cmp.Compare(a["id"].(string), b["id"].(string))
	})
	// Limit repeated examples from one caller file before scoring either tool.
	var sample []map[string]any
	filesInSample := make(map[string]bool)
	for _, item := range cases {
		path := item["caller"].([]any)[0].(string)
		if !filesInSample[path] {
			filesInSample[path] = true
			sample = append(sample, item)
		}
		if len(sample) == 8 {
			break
		}
	}
	return sample
}

func main() {
	if len(os.Args) < 2 {
		panic("usage: go run freeze_go.go /path/to/project [...]")
	}
	out := json.NewEncoder(os.Stdout)
	out.SetEscapeHTML(false)
	for _, path := range os.Args[1:] {
		root, err := filepath.Abs(path)
		if err != nil {
			panic(err)
		}
		for _, item := range functions(root) {
			if err := out.Encode(item); err != nil {
				panic(err)
			}
		}
	}
}
