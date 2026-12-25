(ns app.use
  (:require [app.shapes :as s :refer [unit]]
            [b.other :as o]
            [clojure.string :as str]))

(defn total [] (s/area (s/->Circle 2)))

(defn from-map [] (s/map->Circle {:r 3}))

(defn referred [] (s/area (unit)))

(defn shadowed [area] (area 1))

(defn shadowed-arity ([unit] (unit)) ([x unit] (unit)))

(defn absent [] (o/missing))

(defn keeps [] (o/unit) (unit))
